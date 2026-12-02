//! Git 引擎适配层。
//!
//! 引擎分工（红线 R2，见技术方案 3 节）：
//! - **读**：status / log / refs / tags / config / blob / tree / blame → `git2`
//!   （进程内、复用 index stat 缓存，高频操作不能吃子进程启动开销）
//! - **写**：commit / merge / rebase / reset / stash / fetch / push / clone → `git` CLI
//!   （libgit2 不执行 hooks，且 LFS filter 与 commit.gpgsign 都要自实现）
//!
//! CLI 解析硬约束：一律 `-c core.quotepath=false` + `-z`（NUL 分隔），
//! 规避中文 / 空格 / emoji / 换行路径。这个决定从第一行解析代码就要落地。
//!
//! 当前进度：git 版本探测 + 仓库打开（只读快照）+ 分支列表与分支操作。

use std::fmt;
use std::path::Path;

use git2::{BranchType, Oid, Repository, Status, StatusOptions};
use gitfrost_ipc::{ErrCode, IpcError, IpcResult, RemoteInfo, RepoInfo, RepoStatusStat};

mod branch;
mod cli;

pub use branch::{create_branch, delete_branch, list_branches, rename_branch, switch_branch};
pub use cli::detect_git;

/// git 最低可用版本：低于此版本禁用写操作，但仍允许只读（见风险 R9）。
pub const MINIMUM_GIT: GitVersion = GitVersion {
    major: 2,
    minor: 30,
    patch: 0,
};

/// git 语义化版本。
///
/// Windows 版 git 的 `git --version` 输出形如 `git version 2.43.0.windows.1`，
/// 第四段是发行版后缀，不参与比较。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl GitVersion {
    /// 从 `git --version` 的原始输出里提取版本号。
    ///
    /// 容忍前缀（`git version `）、发行版后缀（`.windows.1` / `.apple.1`）与
    /// 缺失的 patch 段（`2.30` → `2.30.0`）。
    pub fn parse(raw: &str) -> Option<Self> {
        let token = raw
            .split_whitespace()
            .find(|part| part.starts_with(|c: char| c.is_ascii_digit()))?;

        let mut parts = token.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts
            .next()
            .map(|p| p.trim_end_matches(|c: char| !c.is_ascii_digit()))
            .unwrap_or("0")
            .parse()
            .unwrap_or(0);

        Some(Self {
            major,
            minor,
            patch,
        })
    }

    /// 是否满足写操作要求的最低版本。
    pub fn meets_minimum(&self) -> bool {
        *self >= MINIMUM_GIT
    }
}

impl fmt::Display for GitVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 索引侧变更位（已暂存）。
const INDEX_FLAGS: Status = Status::INDEX_NEW
    .union(Status::INDEX_MODIFIED)
    .union(Status::INDEX_DELETED)
    .union(Status::INDEX_RENAMED)
    .union(Status::INDEX_TYPECHANGE);

/// 工作区侧变更位（未暂存）。`WT_NEW` 单独算未跟踪，不并入此项。
const WT_FLAGS: Status = Status::WT_MODIFIED
    .union(Status::WT_DELETED)
    .union(Status::WT_RENAMED)
    .union(Status::WT_TYPECHANGE);

/// 打开仓库并返回只读快照。
///
/// 走 `Repository::discover`，因此传入仓库内任意子目录也能命中 —— 这是
/// 「打开仓库」体验的一部分（用户常见行为是选中 `src/` 之类的子目录）。
///
/// 只读，不改 index，不写任何文件。
pub fn open_repo(path: &Path) -> IpcResult<RepoInfo> {
    let repo = discover(path)?;

    let git_dir = repo.path().to_path_buf();
    let workdir = repo.workdir().map(Path::to_path_buf);
    let is_bare = repo.is_bare();
    let is_empty = repo.is_empty().unwrap_or(false);

    // 展示用路径：裸仓库取 git 目录，普通仓库取工作区
    let root = workdir.as_deref().unwrap_or(&git_dir);
    let display_path = normalize(root);
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path.clone());

    let (head_branch, head_short, head_summary, head_time) = read_head(&repo);

    let (upstream, ahead, behind) = read_tracking(&repo, head_branch.as_deref());

    Ok(RepoInfo {
        path: display_path,
        git_dir: normalize(&git_dir),
        name,
        head_branch,
        head_short,
        head_summary,
        head_time,
        upstream,
        ahead,
        behind,
        is_bare,
        is_empty,
        status: read_status(&repo),
        remotes: read_remotes(&repo),
        branch_count: repo
            .branches(Some(BranchType::Local))
            .map(|iter| iter.flatten().count())
            .unwrap_or(0),
        tag_count: repo
            .tag_names(None)
            .map(|names| names.iter().flatten().count())
            .unwrap_or(0),
    })
}

/// 向上发现仓库并统一错误映射。
///
/// `open_repo` 与分支模块共用一个入口，避免错码映射在两处漂移。
pub(crate) fn discover(path: &Path) -> IpcResult<Repository> {
    if !path.exists() {
        return Err(IpcError::new(
            ErrCode::NotFound,
            format!("路径不存在：{}", path.display()),
        ));
    }

    Repository::discover(path).map_err(|err| match err.code() {
        git2::ErrorCode::NotFound => IpcError::new(
            ErrCode::NotARepo,
            format!("{} 不是 Git 仓库", path.display()),
        )
        .with_hint("请选择包含 .git 的目录，或仓库内的任意子目录"),
        _ => IpcError::new(ErrCode::Internal, err.message().to_string()),
    })
}

/// 读 HEAD 的分支名、短 sha、标题与提交时间。
///
/// 空仓库的 HEAD 指向尚未存在的分支，`repo.head()` 返回 `UnbornBranch`，
/// 这里按「无 HEAD」处理而不是报错。
fn read_head(repo: &Repository) -> (Option<String>, Option<String>, Option<String>, Option<i64>) {
    let Ok(head) = repo.head() else {
        return (None, None, None, None);
    };

    let branch = if head.is_branch() {
        // git2 0.21：shorthand() 由 Option<&str> 改为 Result<&str, Error>
        head.shorthand().ok().map(str::to_string)
    } else {
        None
    };

    let commit = head.peel_to_commit().ok();
    let short = commit.as_ref().map(|c| short_oid(c.id()));
    let summary = commit
        .as_ref()
        // git2 0.21：summary() -> Result<Option<&str>, Error>
        .and_then(|c| c.summary().ok().flatten())
        .map(str::to_string);
    let time = commit.as_ref().map(|c| c.time().seconds());

    (branch, short, summary, time)
}

/// 读上游分支与 ahead / behind。
///
/// 上游不存在（新分支未 push）时返回 `(None, 0, 0)`，不视为错误。
fn read_tracking(repo: &Repository, branch: Option<&str>) -> (Option<String>, usize, usize) {
    let Some(branch_name) = branch else {
        return (None, 0, 0);
    };

    let Ok(local) = repo.find_branch(branch_name, BranchType::Local) else {
        return (None, 0, 0);
    };

    let Ok(upstream) = local.upstream() else {
        return (None, 0, 0);
    };

    let upstream_name = upstream.name().ok().flatten().map(str::to_string);

    let (ahead, behind) = match (local.get().target(), upstream.get().target()) {
        (Some(local_oid), Some(upstream_oid)) => repo
            .graph_ahead_behind(local_oid, upstream_oid)
            .unwrap_or((0, 0)),
        _ => (0, 0),
    };

    (upstream_name, ahead, behind)
}

/// 统计工作区状态。
///
/// 分类规则：
/// - 冲突单独计数，且不计入暂存 / 未暂存（冲突文件在两个视图都存在，重复计会让数字虚高）
/// - `WT_NEW` 计为未跟踪
/// - 其余按 index / 工作区分侧计
fn read_status(repo: &Repository) -> RepoStatusStat {
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .exclude_submodules(true);

    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return RepoStatusStat::default();
    };

    let mut stat = RepoStatusStat::default();
    for entry in statuses.iter() {
        let s = entry.status();

        if s.is_conflicted() {
            stat.conflicted += 1;
            continue;
        }

        if s.contains(Status::WT_NEW) {
            stat.untracked += 1;
            continue;
        }

        if s.intersects(INDEX_FLAGS) {
            stat.staged += 1;
        }
        if s.intersects(WT_FLAGS) {
            stat.unstaged += 1;
        }
    }

    stat
}

/// 读远端列表。读不到 URL 的远端也保留，前端展示为空即可。
fn read_remotes(repo: &Repository) -> Vec<RemoteInfo> {
    let Ok(names) = repo.remotes() else {
        return Vec::new();
    };

    names
        .iter()
        // Item 是 Result<Option<&str>, Error>：非 UTF-8 名称与读取失败都跳过
        .filter_map(|item| item.ok().flatten())
        .map(|name| RemoteInfo {
            name: name.to_string(),
            url: repo
                .find_remote(name)
                .ok()
                // git2 0.21：url() -> Result<&str, Error>，借用 Remote，
                // 必须在闭包内就转成 String，否则借用无法带出
                .and_then(|r| r.url().ok().map(str::to_string))
                .unwrap_or_default(),
        })
        .collect()
}

/// 短 sha（7 位）。
pub(crate) fn short_oid(oid: Oid) -> String {
    let full = oid.to_string();
    full[..7.min(full.len())].to_string()
}

/// 路径转展示字符串。
///
/// 非 UTF-8 字节（Windows 上的 GBK 老目录）会变成替换字符 —— 这是 IPC 边界
/// 的已知取舍，方案 9.1 要求后续改为字节数组通道。当前阶段先保证不 panic。
pub(crate) fn normalize(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    // git2 的 discover / repo.path() 返回的路径混用正斜杠（`C:/a/b`），
    // 与 Windows 原生反斜杠不一致，界面上会出现混合分隔符。
    let text = if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw
    };
    // Windows 下统一去掉尾部分隔符，便于前端拼接；盘符根（`D:\`）保留
    if text.len() > 3 {
        text.trim_end_matches(['\\', '/']).to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_build_suffix() {
        let v = GitVersion::parse("git version 2.43.0.windows.1").unwrap();
        assert_eq!(v, GitVersion { major: 2, minor: 43, patch: 0 });
        assert!(v.meets_minimum());
    }

    #[test]
    fn parses_macos_suffix() {
        let v = GitVersion::parse("git version 2.39.3 (Apple Git-146)").unwrap();
        assert_eq!(v.major, 2);
        assert_eq!(v.minor, 39);
    }

    #[test]
    fn tolerates_missing_patch() {
        let v = GitVersion::parse("git version 2.30").unwrap();
        assert_eq!(v, GitVersion { major: 2, minor: 30, patch: 0 });
        assert!(v.meets_minimum());
    }

    #[test]
    fn rejects_too_old() {
        let v = GitVersion::parse("git version 2.17.1").unwrap();
        assert!(!v.meets_minimum());
    }

    #[test]
    fn rejects_garbage() {
        assert!(GitVersion::parse("fatal: not a git command").is_none());
    }
}

/// `open_repo` 的集成测试：在真实临时仓库上验证，不用 mock。
///
/// 每个用例自建独立目录并清理；`Repository` 句柄必须先 drop，
/// 否则 Windows 上目录删不掉（文件被占用）。
#[cfg(test)]
mod repo_tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("gitfrost-test-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("创建临时目录失败");
        path
    }

    /// 建一个带首个提交的仓库，返回 (目录, 提交 oid)。
    fn init_repo_with_commit(tag: &str) -> (PathBuf, Oid) {
        let dir = temp_dir(tag);
        let repo = Repository::init(&dir).expect("init 失败");

        fs::write(dir.join("a.txt"), "hello\n").expect("写文件失败");
        let mut index = repo.index().expect("index 失败");
        index.add_path(Path::new("a.txt")).expect("add 失败");
        index.write().expect("index write 失败");
        let tree_id = index.write_tree().expect("write_tree 失败");
        let tree = repo.find_tree(tree_id).expect("find_tree 失败");
        let sig = git2::Signature::now("gitfrost", "test@gitfrost.local").expect("签名失败");
        let oid = repo
            .commit(Some("HEAD"), &sig, &sig, "first commit", &tree, &[])
            .expect("commit 失败");

        drop(tree);
        drop(index);
        drop(repo);
        (dir, oid)
    }

    #[test]
    fn opens_empty_repo() {
        let dir = temp_dir("empty");
        Repository::init(&dir).expect("init 失败");

        let info = open_repo(&dir).expect("open_repo 应成功");
        assert!(info.is_empty, "新建仓库应为空");
        assert!(info.head_short.is_none(), "空仓库无 HEAD 提交");
        assert_eq!(info.status.untracked, 0);
        assert_eq!(info.branch_count, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_head_summary_and_short_sha() {
        let (dir, oid) = init_repo_with_commit("head");
        let expected = oid.to_string();

        let info = open_repo(&dir).expect("open_repo 应成功");
        assert!(!info.is_empty);
        assert_eq!(info.head_short.as_deref(), Some(&expected[..7]));
        assert_eq!(info.head_summary.as_deref(), Some("first commit"));
        assert!(info.head_time.is_some());
        assert_eq!(info.status.staged, 0);
        assert_eq!(info.status.unstaged, 0);
        assert_eq!(info.status.untracked, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn distinguishes_staged_unstaged_untracked() {
        let (dir, _) = init_repo_with_commit("status");

        // 未跟踪
        fs::write(dir.join("new.txt"), "x").unwrap();
        let info = open_repo(&dir).unwrap();
        assert_eq!(info.status.untracked, 1);
        assert_eq!(info.status.staged, 0);
        assert_eq!(info.status.unstaged, 0);

        // 改已跟踪文件但不 add → 未暂存
        fs::write(dir.join("a.txt"), "changed\n").unwrap();
        let info = open_repo(&dir).unwrap();
        assert_eq!(info.status.unstaged, 1, "已跟踪文件改动应计入未暂存");
        assert_eq!(info.status.untracked, 1);

        // add 后 → 已暂存
        {
            let repo = Repository::open(&dir).unwrap();
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("a.txt")).unwrap();
            index.write().unwrap();
        }
        let info = open_repo(&dir).unwrap();
        assert_eq!(info.status.staged, 1, "add 之后应计入已暂存");
        assert_eq!(info.status.unstaged, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_from_nested_subdir() {
        let dir = temp_dir("nested");
        Repository::init(&dir).expect("init 失败");
        let nested = dir.join("src").join("deep");
        fs::create_dir_all(&nested).unwrap();

        let info = open_repo(&nested).expect("子目录应能向上发现仓库");
        assert_eq!(info.path, normalize(&dir), "应回到仓库根而不是子目录");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_plain_directory() {
        let dir = temp_dir("plain");
        let err = open_repo(&dir).expect_err("普通目录应失败");
        assert!(matches!(err.code, ErrCode::NotARepo));
        assert!(err.hint.is_some(), "应给出可操作的提示");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_missing_path() {
        let dir = temp_dir("missing");
        let gone = dir.join("does-not-exist");
        let err = open_repo(&gone).expect_err("不存在的路径应失败");
        assert!(matches!(err.code, ErrCode::NotFound));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes_trailing_separator() {
        assert_eq!(normalize(Path::new("D:\\work\\repo\\")), "D:\\work\\repo");
        assert_eq!(normalize(Path::new("D:\\work\\repo")), "D:\\work\\repo");
        // 盘符根本身不能被裁成 "D:"
        assert_eq!(normalize(Path::new("D:\\")), "D:\\");
    }
}
