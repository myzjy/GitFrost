import { t, type MessageKey } from "../i18n";
import type { RepoInfo, SyncKind, SyncReport } from "../lib/ipc";

interface Props {
  repo: RepoInfo;
  /** Sync currently running, null when idle */
  running: SyncKind | null;
  /** Last streamed progress line */
  progress: string | null;
  /** Writes are available (git present and new enough, worktree not bare) */
  writable: boolean;
  /** Another write is in flight */
  busy: boolean;
  /** Result of the previous run, kept until the next one starts */
  lastReport: SyncReport | null;
  onFetch: () => void;
  onPull: () => void;
  onPush: () => void;
  onCancel: () => void;
}

const KIND_KEYS: Record<SyncKind, MessageKey> = {
  fetch: "sync.kind.fetch",
  pull: "sync.kind.pull",
  push: "sync.kind.push",
};

/**
 * Remote strip above the workspace: current branch, ahead / behind, and the
 * three operations.
 *
 * It stays visible during a run because that is when the user needs the cancel
 * button; progress text comes from streamed stderr lines, not from a poll.
 */
export default function SyncBar({
  repo,
  running,
  progress,
  writable,
  busy,
  lastReport,
  onFetch,
  onPull,
  onPush,
  onCancel,
}: Props) {
  const hasUpstream = repo.upstream !== null;
  const reportLine = lastReport?.lines.at(-1) ?? null;

  const statusText = running
    ? (progress ?? t("sync.working", { kind: t(KIND_KEYS[running]) }))
    : (reportLine ?? t("sync.ffOnly"));

  return (
    <section className="syncbar">
      <span className="syncbar-branch" title={repo.upstream ?? undefined}>
        {repo.headBranch ?? t("repo.detached")}
      </span>

      <span className="syncbar-track">
        {repo.ahead > 0 && <span className="track-up">↑{repo.ahead}</span>}
        {repo.behind > 0 && <span className="track-down">↓{repo.behind}</span>}
        {repo.ahead === 0 && repo.behind === 0 && (
          <span className="track-synced">
            {hasUpstream ? t("repo.synced") : t("repo.upstreamUnset")}
          </span>
        )}
      </span>

      <span
        className={`syncbar-status${running ? " is-running" : ""}`}
        title={statusText}
      >
        {statusText}
      </span>

      <div className="syncbar-actions">
        {running ? (
          <>
            <span className="syncbar-spinner" aria-hidden="true" />
            <button type="button" className="btn btn-ghost btn-sm" onClick={onCancel}>
              {t("sync.cancel")}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={onFetch}
              disabled={!writable || busy}
            >
              {t("sync.fetch")}
            </button>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={onPull}
              disabled={!writable || busy || !hasUpstream}
              title={hasUpstream ? undefined : t("sync.pullNoUpstream")}
            >
              {t("sync.pull")}
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={onPush}
              disabled={!writable || busy || repo.headBranch === null}
              title={
                repo.headBranch === null ? t("sync.pushDetached") : undefined
              }
            >
              {t("sync.push")}
            </button>
          </>
        )}
      </div>
    </section>
  );
}
