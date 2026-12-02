import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

/**
 * IPC 错误信封，对齐技术方案 7.1 节。
 * 前端只按 code 决定交互分支，message 仅用于展示，禁止解析文案。
 */
export interface IpcError {
  code: IpcErrorCode;
  message: string;
  hint?: string;
}

export type IpcErrorCode =
  | "internal"
  | "notFound"
  | "gitMissing"
  | "permissionDenied"
  | "conflict"
  | "cancelled"
  | "notARepo"
  | "emptyRepo"
  | "alreadyExists"
  | "branchNotFound"
  | "notMerged"
  | "dirtyWorktree"
  | "currentBranch"
  | "invalidName";

/** 后端返回的运行时信息，用于验证 IPC 链路是否打通 */
export interface AppInfo {
  name: string;
  version: string;
  buildProfile: string;
  rustTarget: string;
}

/** 是否跑在 Tauri 容器里（false 表示纯浏览器 dev，invoke 不可用） */
export const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export function appInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}

/** 远端仓库 */
export interface RemoteInfo {
  name: string;
  url: string;
}

/** 工作区状态统计（只给计数，明细属于 status 模块） */
export interface RepoStatusStat {
  staged: number;
  unstaged: number;
  untracked: number;
  conflicted: number;
}

/**
 * 仓库只读快照。UI 不持有 Git 真相（红线 R1），
 * 任何状态变更都以后端回推的快照为准。
 */
export interface RepoInfo {
  path: string;
  gitDir: string;
  name: string;
  headBranch: string | null;
  headShort: string | null;
  headSummary: string | null;
  headTime: number | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  isBare: boolean;
  isEmpty: boolean;
  status: RepoStatusStat;
  remotes: RemoteInfo[];
  branchCount: number;
  tagCount: number;
}

/** 本地分支（侧栏一行） */
export interface BranchInfo {
  name: string;
  isHead: boolean;
  upstream: string | null;
  ahead: number;
  behind: number;
  tipShort: string | null;
  tipSummary: string | null;
  tipTime: number | null;
}

/** 分支列表快照 */
export interface BranchList {
  local: BranchInfo[];
  head: string | null;
}

/**
 * git 运行环境。
 * meetsMinimum = false 时只读仍可用，写操作必须禁用并提示升级。
 */
export interface GitEnv {
  path: string;
  version: string;
  meetsMinimum: boolean;
}

/** 打开仓库，后端走 Repository::discover，子目录也能命中 */
export function openRepo(path: string): Promise<RepoInfo> {
  return invoke<RepoInfo>("repo_open", { path });
}

/** 探测本机 git（版本 + 路径 + 是否满足写操作下限） */
export function gitDetect(): Promise<GitEnv> {
  return invoke<GitEnv>("git_detect");
}

/** 本地分支列表 */
export function branchList(path: string): Promise<BranchList> {
  return invoke<BranchList>("branch_list", { path });
}

/** 新建分支；checkout 为 true 时创建后立即切换 */
export function branchCreate(
  path: string,
  name: string,
  startPoint: string | null,
  checkout: boolean,
): Promise<BranchList> {
  return invoke<BranchList>("branch_create", {
    path,
    name,
    startPoint,
    checkout,
  });
}

/** 切换分支 */
export function branchSwitch(
  path: string,
  name: string,
): Promise<BranchList> {
  return invoke<BranchList>("branch_switch", { path, name });
}

/** 删除分支；force 为 true 时丢弃未合入提交（git branch -D） */
export function branchDelete(
  path: string,
  name: string,
  force: boolean,
): Promise<BranchList> {
  return invoke<BranchList>("branch_delete", { path, name, force });
}

/** 重命名分支 */
export function branchRename(
  path: string,
  oldName: string,
  newName: string,
): Promise<BranchList> {
  return invoke<BranchList>("branch_rename", { path, oldName, newName });
}

/**
 * 弹出系统文件夹选择器。
 * 用户取消返回 null（不是错误），调用方需区分「取消」与「失败」。
 */
export async function pickRepoDir(): Promise<string | null> {
  const selected = await open({
    directory: true,
    multiple: false,
    title: "选择 Git 仓库目录",
  });
  return typeof selected === "string" ? selected : null;
}

/**
 * 把任意 reject 值收敛成 IpcError。
 * Tauri 只会把后端 IpcError 原样序列化回来，但网络/序列化异常没有 code，
 * 前端必须兜住，否则界面会显示 "[object Object]"。
 */
export function toIpcError(err: unknown): IpcError {
  if (typeof err === "object" && err !== null && "message" in err) {
    const partial = err as Partial<IpcError>;
    return {
      code: partial.code ?? "internal",
      message: String(partial.message ?? ""),
      hint: partial.hint,
    };
  }
  if (err instanceof Error) {
    return { code: "internal", message: err.message };
  }
  return { code: "internal", message: String(err) };
}
