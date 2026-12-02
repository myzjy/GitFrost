//! 分支：**读走 git2，写走 git CLI**。
//!
//! 读（列表）：`repo.branches(Local)` 在进程内完成，配合上游 ahead/behind，
//! 侧栏滚动与刷新都不吃子进程开销。
//!
//! 写（新建 / 切换 / 删除 / 重命名）：全部交给 git CLI —— 分支切换会触发
//! `post-checkout` hook，libgit2 不会。

use std::path::{Path, PathBuf};

use git2::{BranchType, Oid, Repository};
use gitfrost_ipc::{BranchInfo, BranchList, ErrCode, IpcError, IpcResult};

use crate::cli;

/// 列出本地分支。
pub fn list_branches(path: &Path) -> IpcResult<BranchList> {
    let repo = crate::discover(path)?;
    let head = current_branch(&repo);

    let branches = repo
        .branches(Some(BranchType::Local))
        .map_err(|err| IpcError::new(ErrCode::Internal, err.message().to_string()))?;

    let mut local = Vec::new();
    for item in branches {
        let Ok((branch, _)) = item else {
            // 单个分支读取失败不该让整个侧栏报错，跳过即可
            continue;
        };

        // git2 0.21：name() -> Result<Option<&str>, Error>，非 UTF-8 名称返回 None
        let Some(name) = branch.name().ok().flatten().map(str::to_string) else {
            continue;
        };

        let is_head = branch.is_head();
        let (upstream, ahead, behind) = read_tracking(&repo, &branch);
        let (tip_short, tip_summary, tip_time) = read_tip(&repo, branch.get().target());

        local.push(BranchInfo {
            name,
            is_head,
            upstream,
            ahead,
            behind,
            tip_short,
            tip_summary,
            tip_time,
        });
    }

    // 按名称排序（大小写不敏感），当前分支由前端额外高亮，不改变顺序 ——
    // 顺序随 HEAD 变化会让侧栏在切换后整体跳动
    local.sort_by_key(|b| b.name.to_lowercase());

    Ok(BranchList { local, head })
}

/// 新建分支。`checkout = true` 时创建后立即切换（`git switch -c`）。
///
/// `start_point` 为空表示从当前 HEAD 起；也可传 `origin/main` 这类远端引用，
/// 此时 git 会自动建立上游追踪。
pub fn create_branch(
    path: &Path,
    name: &str,
    start_point: Option<&str>,
    checkout: bool,
) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let start = match start_point.map(str::trim).filter(|s| !s.is_empty()) {
        Some(point) if point.starts_with('-') => {
            return Err(IpcError::new(
                ErrCode::InvalidName,
                format!("起点不能以 - 开头：{point}"),
            ))
        }
        other => other,
    };

    let root = repo_root(path)?;
    let mut args = vec![if checkout { "switch" } else { "branch" }];
    if checkout {
        args.push("-c");
    }
    args.push(&name);
    if let Some(point) = start {
        args.push(point);
    }

    cli::run_git(&root, &args)?;
    list_branches(path)
}

/// 切换分支（`git switch`）。
pub fn switch_branch(path: &Path, name: &str) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["switch", &name])?;
    list_branches(path)
}

/// 删除分支。`force = false` 时 git 会拒绝删除未合入的分支。
pub fn delete_branch(path: &Path, name: &str, force: bool) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let name = validate_name(name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["branch", if force { "-D" } else { "-d" }, &name])?;
    list_branches(path)
}

/// 重命名分支（`git branch -m`，不改变当前检出状态）。
pub fn rename_branch(path: &Path, old_name: &str, new_name: &str) -> IpcResult<BranchList> {
    cli::ensure_write_ready()?;
    let old_name = validate_name(old_name)?;
    let new_name = validate_name(new_name)?;
    let root = repo_root(path)?;

    cli::run_git(&root, &["branch", "-m", &old_name, &new_name])?;
    list_branches(path)
}

/// 分支名校验。
///
/// 先挡掉明显的坏输入，再交给 `git_branch_name_is_valid`（等价于
/// `git check-ref-format --branch`），不自己实现 ref 规则。
fn validate_name(name: &str) -> IpcResult<String> {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err(IpcError::new(ErrCode::InvalidName, "分支名不能为空")
            .with_hint("例如 feat/branch-sidebar"));
    }
    if trimmed.starts_with('-') {
        return Err(IpcError::new(
            ErrCode::InvalidName,
            format!("分支名不能以 - 开头：{trimmed}"),
        ));
    }

    match git2::Branch::name_is_valid(trimmed) {
        Ok(true) => Ok(trimmed.to_string()),
        Ok(false) => Err(IpcError::new(
            ErrCode::InvalidName,
            format!("{trimmed} 不是合法的分支名"),
        )
        .with_hint("不能含空格、`..`、`~`、`^`、`:`、`?`、`*`、`[`、`\\`，也不能以 `/` 或 `.` 结尾")),
        Err(err) => Err(IpcError::new(ErrCode::Internal, err.message().to_string())),
    }
}

/// 找出 CLI 的工作目录：普通仓库用工作区，裸仓库用 .git 目录本身。
fn repo_root(path: &Path) -> IpcResult<PathBuf> {
    let repo = crate::discover(path)?;
    Ok(repo
        .workdir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo.path().to_path_buf()))
}

fn current_branch(repo: &Repository) -> Option<String> {
    let head = repo.head().ok()?;
    if !head.is_branch() {
        return None;
    }
    head.shorthand().ok().map(str::to_string)
}

fn read_tracking(
    repo: &Repository,
    branch: &git2::Branch<'_>,
) -> (Option<String>, usize, usize) {
    let Ok(upstream) = branch.upstream() else {
        return (None, 0, 0);
    };
    let name = upstream.name().ok().flatten().map(str::to_string);

    let (ahead, behind) = match (branch.get().target(), upstream.get().target()) {
        (Some(local), Some(up)) => repo.graph_ahead_behind(local, up).unwrap_or((0, 0)),
        _ => (0, 0),
    };

    (name, ahead, behind)
}

fn read_tip(repo: &Repository, oid: Option<Oid>) -> (Option<String>, Option<String>, Option<i64>) {
    let Some(oid) = oid else {
        return (None, None, None);
    };
    let Ok(commit) = repo.find_commit(oid) else {
        return (Some(crate::short_oid(oid)), None, None);
    };

    (
        Some(crate::short_oid(oid)),
        commit.summary().ok().flatten().map(str::to_string),
        Some(commit.time().seconds()),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn temp_repo(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-branch-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("创建临时目录失败");
        Repository::init(&path).expect("init 失败");
        path
    }

    /// 写文件并提交到 HEAD，返回提交 oid。函数结束即释放所有 git2 句柄，
    /// 否则 Windows 上目录被占用，后续 CLI 操作与清理都会失败。
    fn commit_file(dir: &Path, file: &str, content: &str, message: &str) -> Oid {
        let repo = Repository::open(dir).expect("open 失败");
        fs::write(dir.join(file), content).expect("写文件失败");

        let mut index = repo.index().expect("index 失败");
        index.add_path(Path::new(file)).expect("add 失败");
        index.write().expect("index 写失败");
        let tree_id = index.write_tree().expect("write_tree 失败");
        let tree = repo.find_tree(tree_id).expect("find_tree 失败");

        let sig = git2::Signature::now("gitfrost", "test@gitfrost.local").expect("签名失败");
        let parents: Vec<git2::Commit> = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .into_iter()
            .collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();

        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parent_refs)
            .expect("commit 失败")
    }

    fn head_name(path: &Path) -> String {
        list_branches(path)
            .expect("list 失败")
            .head
            .expect("应有当前分支")
    }

    /// 本机没有可用的 git 时跳过写路径用例（只读仍可测）。
    fn git_ready() -> bool {
        match cli::detect_git(None) {
            Ok(env) => env.meets_minimum,
            Err(_) => false,
        }
    }

    #[test]
    fn lists_branches_with_tip_info() {
        let dir = temp_repo("list");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        if git_ready() {
            create_branch(&dir, "feat/x", None, false).expect("新建分支失败");
        }

        let list = list_branches(&dir).expect("list 失败");
        assert_eq!(list.head.as_deref(), Some(base.as_str()));
        assert!(!list.local.is_empty());

        let current = list
            .local
            .iter()
            .find(|b| b.name == base)
            .expect("应能找回当前分支");
        assert!(current.is_head, "当前分支应标记 is_head");
        assert_eq!(current.tip_summary.as_deref(), Some("first commit"));
        assert!(current.tip_short.is_some());
        assert!(current.tip_time.is_some());
        assert!(current.upstream.is_none(), "临时仓库没有上游");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_without_checkout() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("create-keep");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        let list = create_branch(&dir, "dev", None, false).expect("新建分支失败");
        assert_eq!(list.head.as_deref(), Some(base.as_str()), "不该切换分支");
        assert!(list.local.iter().any(|b| b.name == "dev"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_and_switches() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("create-switch");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        let list = create_branch(&dir, "feat/sidebar", None, true).expect("创建并切换失败");
        assert_eq!(list.head.as_deref(), Some("feat/sidebar"));
        assert!(list.local.iter().any(|b| b.name == "feat/sidebar" && b.is_head));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_duplicate_branch() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("dup");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "dev", None, false).expect("首次创建应成功");

        let err = create_branch(&dir, "dev", None, false).expect_err("重名应失败");
        assert!(matches!(err.code, ErrCode::AlreadyExists), "实际是 {:?}", err.code);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_names() {
        let dir = temp_repo("invalid");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        for bad in ["", "   ", "has space", "a..b", "-dash"] {
            let err = create_branch(&dir, bad, None, false)
                .expect_err(&format!("{bad:?} 应被判为非法"));
            assert!(
                matches!(err.code, ErrCode::InvalidName),
                "{bad:?} 实际错误码 {:?}",
                err.code
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn switch_refuses_dirty_worktree() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("dirty");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "old", None, false).expect("建分支失败");

        // 在主干上再提交一次，然后改脏工作区
        commit_file(&dir, "a.txt", "hello again\n", "second commit");
        fs::write(dir.join("a.txt"), "uncommitted\n").expect("写脏文件失败");

        let err = switch_branch(&dir, "old").expect_err("脏工作区切换应被拒绝");
        assert!(
            matches!(err.code, ErrCode::DirtyWorktree),
            "实际错误码 {:?}，message={}",
            err.code,
            err.message
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletes_merged_branch() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("delete-merged");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "temp", None, false).expect("建分支失败");

        let list = delete_branch(&dir, "temp", false).expect("删除已合入分支应成功");
        assert!(!list.local.iter().any(|b| b.name == "temp"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmerged_branch_needs_force() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("unmerged");
        commit_file(&dir, "a.txt", "hello\n", "first commit");

        create_branch(&dir, "work", None, true).expect("建分支失败");
        commit_file(&dir, "b.txt", "branch only\n", "branch commit");

        // 回到别的分支再删 work，否则删的是当前分支
        let list = list_branches(&dir).expect("list 失败");
        let other = list
            .local
            .iter()
            .find(|b| b.name != "work")
            .expect("应有另一分支")
            .name
            .clone();
        switch_branch(&dir, &other).expect("切回主干失败");

        let err = delete_branch(&dir, "work", false).expect_err("未合入分支应拒绝删除");
        assert!(matches!(err.code, ErrCode::NotMerged), "实际 {:?}", err.code);

        let list = delete_branch(&dir, "work", true).expect("强制删除应成功");
        assert!(!list.local.iter().any(|b| b.name == "work"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_delete_current_branch() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("delete-current");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        let base = head_name(&dir);

        let err = delete_branch(&dir, &base, true).expect_err("删当前分支应失败");
        assert!(
            matches!(err.code, ErrCode::CurrentBranch),
            "实际 {:?}，message={}",
            err.code,
            err.message
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renames_branch() {
        if !git_ready() {
            eprintln!("skip: 本机 git 不可用");
            return;
        }
        let dir = temp_repo("rename");
        commit_file(&dir, "a.txt", "hello\n", "first commit");
        create_branch(&dir, "old-name", None, false).expect("建分支失败");

        let list = rename_branch(&dir, "old-name", "new-name").expect("重命名失败");
        assert!(!list.local.iter().any(|b| b.name == "old-name"));
        assert!(list.local.iter().any(|b| b.name == "new-name"));

        let _ = fs::remove_dir_all(&dir);
    }
}
