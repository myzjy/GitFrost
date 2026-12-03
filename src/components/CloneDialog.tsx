import { useEffect, useRef, useState } from "react";

import { t, useLocale } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  onSyncProgress,
  pickRepoDir,
  repoClone,
  syncCancel,
  toIpcError,
  type CloneReport,
  type IpcError,
} from "../lib/ipc";

interface Props {
  onClose: () => void;
  onCloned: (report: CloneReport) => void;
}

/**
 * Derives a folder name from a repository URL.
 *
 * Handles the three forms git accepts: `https://host/a/b.git`,
 * `git@host:a/b.git` and a plain local path. A trailing `.git` is stripped because
 * nobody wants a folder called `repo.git`.
 */
function deriveName(url: string): string {
  const trimmed = url.trim().replace(/[/\\]+$/, "");
  if (trimmed.length === 0) return "";
  const tail = trimmed.split(/[/:\\]/).filter(Boolean).pop() ?? "";
  return tail.replace(/\.git$/i, "");
}

/** Joins a parent directory and a name without doubling the separator. */
function joinPath(parent: string, name: string): string {
  const separator = parent.includes("\\") ? "\\" : "/";
  return `${parent.replace(/[/\\]+$/, "")}${separator}${name}`;
}

/**
 * Clone dialog.
 *
 * The destination is expressed as "parent folder + name" instead of a raw path:
 * git creates the last segment itself, and asking users to type a full path that
 * does not exist yet is a reliable way to collect typos. The derived name stays
 * editable, and typing in it stops the URL from overwriting it.
 */
export default function CloneDialog({ onClose, onCloned }: Props) {
  useLocale();

  const [url, setUrl] = useState("");
  const [parent, setParent] = useState("");
  const [name, setName] = useState("");
  const [nameEdited, setNameEdited] = useState(false);
  const [branch, setBranch] = useState("");
  const [depth, setDepth] = useState("");
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<string | null>(null);
  const [error, setError] = useState<IpcError | null>(null);

  // The task id has to be visible to the progress listener without re-subscribing.
  const taskRef = useRef<string | null>(null);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | null = null;

    onSyncProgress((event) => {
      if (event.taskId === taskRef.current) setProgress(event.line);
    })
      .then((fn) => {
        if (alive) unlisten = fn;
        else fn();
      })
      .catch(() => {
        // Progress is a nicety; a missing bridge must not block cloning.
      });

    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  const trimmedUrl = url.trim();
  const trimmedName = name.trim();
  const dest = parent && trimmedName ? joinPath(parent, trimmedName) : "";
  const depthValue = depth.trim();
  const depthValid = depthValue === "" || /^[1-9]\d*$/.test(depthValue);
  const canSubmit =
    trimmedUrl.length > 0 && dest.length > 0 && depthValid && !running;

  function changeUrl(next: string) {
    setUrl(next);
    if (!nameEdited) setName(deriveName(next));
  }

  async function chooseParent() {
    const picked = await pickRepoDir(t("clone.pickTitle"));
    if (picked) setParent(picked);
  }

  async function submit() {
    if (!canSubmit) return;

    const taskId = `clone-${Date.now().toString(36)}`;
    taskRef.current = taskId;
    setRunning(true);
    setProgress(null);
    setError(null);

    try {
      const report = await repoClone(
        trimmedUrl,
        dest,
        branch.trim().length > 0 ? branch.trim() : null,
        depthValue === "" ? null : Number(depthValue),
        taskId,
      );
      onCloned(report);
      onClose();
    } catch (err) {
      setError(toIpcError(err));
    } finally {
      taskRef.current = null;
      setRunning(false);
      setProgress(null);
    }
  }

  async function cancel() {
    const taskId = taskRef.current;
    if (!taskId) return;
    try {
      await syncCancel(taskId);
    } catch {
      // The clone can finish between the click and the call; nothing to report.
    }
  }

  const localized = error ? localizeError(error) : null;

  return (
    <div className="modal-mask" role="dialog" aria-modal="true">
      <div className="modal modal-wide">
        <h3>{t("clone.title")}</h3>
        <p className="modal-lede">{t("clone.lede")}</p>

        <label className="field">
          <span>{t("clone.url")}</span>
          <input
            value={url}
            onChange={(event) => changeUrl(event.target.value)}
            placeholder={t("clone.urlPlaceholder")}
            autoFocus
            disabled={running}
          />
        </label>

        <div className="field-grid">
          <label className="field">
            <span>{t("clone.parent")}</span>
            <div className="field-inline">
              <input
                value={parent}
                onChange={(event) => setParent(event.target.value)}
                placeholder={t("clone.parentPlaceholder")}
                disabled={running}
              />
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void chooseParent()}
                disabled={running}
              >
                {t("clone.browse")}
              </button>
            </div>
          </label>

          <label className="field">
            <span>{t("clone.name")}</span>
            <input
              value={name}
              onChange={(event) => {
                setName(event.target.value);
                setNameEdited(true);
              }}
              placeholder={t("clone.namePlaceholder")}
              disabled={running}
            />
          </label>
        </div>

        {dest && (
          <p className="field-hint path-preview">
            {t("clone.destination")} <code>{dest}</code>
          </p>
        )}

        <div className="field-grid">
          <label className="field">
            <span>{t("clone.branch")}</span>
            <input
              value={branch}
              onChange={(event) => setBranch(event.target.value)}
              placeholder={t("clone.branchPlaceholder")}
              disabled={running}
            />
          </label>

          <label className="field">
            <span>{t("clone.depth")}</span>
            <input
              value={depth}
              onChange={(event) => setDepth(event.target.value)}
              placeholder={t("clone.depthPlaceholder")}
              disabled={running}
            />
            <span className="field-hint">
              {depthValid ? t("clone.depthHint") : t("clone.depthInvalid")}
            </span>
          </label>
        </div>

        {running && (
          <p className="clone-progress">
            <span className="spinner" aria-hidden="true" />
            <span className="clone-progress-text">
              {progress ?? t("clone.starting")}
            </span>
          </p>
        )}

        {localized && (
          <p className="modal-error">
            <strong>{localized.message}</strong>
            {localized.detail && localized.detail !== localized.message && (
              <span className="detail">{localized.detail}</span>
            )}
            {localized.hint && <span className="hint">{localized.hint}</span>}
          </p>
        )}

        <div className="modal-actions">
          {running ? (
            <button type="button" className="btn" onClick={() => void cancel()}>
              {t("clone.cancel")}
            </button>
          ) : (
            <button type="button" className="btn" onClick={onClose}>
              {t("clone.cancel")}
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void submit()}
            disabled={!canSubmit}
          >
            {running ? t("clone.working") : t("clone.action")}
          </button>
        </div>
      </div>
    </div>
  );
}
