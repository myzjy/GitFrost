import { useMemo, type ReactNode } from "react";

import { t } from "../i18n";
import type { ChangeKind, FileStatus, WorktreeStatus } from "../lib/ipc";

interface Props {
  status: WorktreeStatus | null;
  /** Row currently open in the diff panel, with the side it shows */
  selection: { path: string; staged: boolean } | null;
  busy: boolean;
  onSelect: (file: FileStatus, staged: boolean) => void;
  onStage: (paths: string[]) => void;
  onUnstage: (paths: string[]) => void;
  onRefresh: () => void;
  /** Pinned below the lists: the commit composer */
  footer?: ReactNode;
}

/** Single-letter badge, the same shorthand `git status` uses. */
const KIND_LETTER: Record<ChangeKind, string> = {
  added: "A",
  modified: "M",
  deleted: "D",
  renamed: "R",
  typeChanged: "T",
  untracked: "U",
  conflicted: "!",
};

/** Split the path so the file name stays visible when the row is narrow. */
function splitPath(path: string): { dir: string; name: string } {
  const slash = path.lastIndexOf("/");
  return slash < 0
    ? { dir: "", name: path }
    : { dir: path.slice(0, slash + 1), name: path.slice(slash + 1) };
}

interface RowProps {
  file: FileStatus;
  kind: ChangeKind;
  /** True when the row belongs to the staged list */
  staged: boolean;
  selected: boolean;
  busy: boolean;
  onSelect: () => void;
  onToggle: () => void;
}

function ChangeRow({
  file,
  kind,
  staged,
  selected,
  busy,
  onSelect,
  onToggle,
}: RowProps) {
  const { dir, name } = splitPath(file.path);
  const actionLabel = staged ? t("changes.unstage") : t("changes.stage");

  return (
    <li>
      {/* A div with role=button: the row contains its own button, and nesting
          one button inside another is invalid HTML. */}
      <div
        className={`change-row${selected ? " is-selected" : ""}`}
        role="button"
        tabIndex={0}
        title={file.origPath ? `${file.origPath} → ${file.path}` : file.path}
        onClick={onSelect}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            onSelect();
          }
        }}
      >
        <span className={`change-kind kind-${kind}`} aria-hidden="true">
          {KIND_LETTER[kind]}
        </span>
        <span className="change-path">
          {dir && <span className="change-dir">{dir}</span>}
          <span className="change-name">{name}</span>
        </span>
        <button
          type="button"
          className="change-action"
          disabled={busy}
          title={actionLabel}
          aria-label={actionLabel}
          onClick={(event) => {
            // Without this the row click would also open the diff.
            event.stopPropagation();
            onToggle();
          }}
        >
          {staged ? "↓" : "↑"}
        </button>
      </div>
    </li>
  );
}

interface SectionProps {
  title: string;
  count: number;
  actionLabel: string;
  actionDisabled: boolean;
  onAction: () => void;
  children: ReactNode;
}

function Section({
  title,
  count,
  actionLabel,
  actionDisabled,
  onAction,
  children,
}: SectionProps) {
  return (
    <div className="change-section">
      <div className="change-section-head">
        <span className="change-section-title">{title}</span>
        <span className="count">{count}</span>
        <button
          type="button"
          className="link-btn"
          disabled={actionDisabled}
          onClick={onAction}
        >
          {actionLabel}
        </button>
      </div>
      <ul className="change-list">{children}</ul>
    </div>
  );
}

/**
 * Right-hand changes column.
 *
 * The panel holds no Git truth: every list arrives from the backend, and every
 * write returns the next snapshot. Local state is limited to "which row is
 * open", which the parent owns so the diff panel stays in sync.
 */
export default function ChangesPanel({
  status,
  selection,
  busy,
  onSelect,
  onStage,
  onUnstage,
  onRefresh,
  footer,
}: Props) {
  const stagedFiles = useMemo(
    () => (status?.files ?? []).filter((file) => file.indexKind !== undefined),
    [status],
  );
  // Conflicted files live in the staged list only: git shows them on both sides
  // and duplicating them makes the panel look like it disagrees with git.
  const unstagedFiles = useMemo(
    () =>
      (status?.files ?? []).filter(
        (file) => !file.isConflicted && file.worktreeKind !== undefined,
      ),
    [status],
  );

  const total = status?.files.length ?? 0;

  return (
    <aside className="sidebar changes">
      <div className="sidebar-head">
        <h2>{t("changes.title")}</h2>
        <div className="changes-head-tools">
          <span className="count">{total}</span>
          <button
            type="button"
            className="icon-btn"
            onClick={onRefresh}
            disabled={busy}
            title={t("changes.refresh")}
            aria-label={t("changes.refresh")}
          >
            ⟳
          </button>
        </div>
      </div>

      {!status ? (
        // No snapshot yet: "loading" while a read is in flight, "clean"
        // otherwise — a bare repository never produces a status at all.
        <p className="sidebar-empty">
          {busy ? t("changes.loading") : t("changes.empty")}
        </p>
      ) : total === 0 ? (
        <p className="sidebar-empty">{t("changes.empty")}</p>
      ) : (
        <div className="changes-body">
          {stagedFiles.length > 0 && (
            <Section
              title={t("changes.staged")}
              count={stagedFiles.length}
              actionLabel={t("changes.unstageAll")}
              actionDisabled={busy}
              onAction={() => onUnstage(stagedFiles.map((file) => file.path))}
            >
              {stagedFiles.map((file) => (
                <ChangeRow
                  key={`staged:${file.path}`}
                  file={file}
                  kind={file.indexKind ?? "modified"}
                  staged
                  selected={
                    selection?.path === file.path && selection.staged === true
                  }
                  busy={busy}
                  onSelect={() => onSelect(file, true)}
                  onToggle={() => onUnstage([file.path])}
                />
              ))}
            </Section>
          )}

          {unstagedFiles.length > 0 && (
            <Section
              title={t("changes.unstaged")}
              count={unstagedFiles.length}
              actionLabel={t("changes.stageAll")}
              actionDisabled={busy}
              onAction={() => onStage(unstagedFiles.map((file) => file.path))}
            >
              {unstagedFiles.map((file) => (
                <ChangeRow
                  key={`unstaged:${file.path}`}
                  file={file}
                  kind={file.worktreeKind ?? "modified"}
                  staged={false}
                  selected={
                    selection?.path === file.path && selection.staged === false
                  }
                  busy={busy}
                  onSelect={() => onSelect(file, false)}
                  onToggle={() => onStage([file.path])}
                />
              ))}
            </Section>
          )}
        </div>
      )}

      {footer}
    </aside>
  );
}
