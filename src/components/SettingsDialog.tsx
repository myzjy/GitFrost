import { useCallback, useEffect, useState } from "react";

import { t, useLocale } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  gitCandidates,
  gitDetect,
  pickGitExecutable,
  settingsRead,
  settingsWrite,
  toIpcError,
  type GitCandidate,
  type GitEnv,
  type IpcError,
} from "../lib/ipc";

interface Props {
  /** Runtime probe result before the dialog opened */
  gitEnv: GitEnv | null;
  onClose: () => void;
  onSaved: (env: GitEnv | null) => void;
}

/**
 * Settings sheet.
 *
 * P0 has exactly one setting worth a UI: which git executable to use. It is
 * picked from what was actually found on this machine, or from the file picker,
 * and validated by the backend before it is written — a broken path must fail
 * here, with the previous configuration still working.
 */
export default function SettingsDialog({ gitEnv, onClose, onSaved }: Props) {
  // null = still loading, "" = use PATH
  const [path, setPath] = useState<string | null>(null);
  const [candidates, setCandidates] = useState<GitCandidate[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  useLocale();

  useEffect(() => {
    let alive = true;
    Promise.all([settingsRead(), gitCandidates()])
      .then(([stored, found]) => {
        if (!alive) return;
        setPath(stored.gitPath ?? "");
        setCandidates(found);
      })
      .catch((err: unknown) => {
        if (!alive) return;
        setPath("");
        setError(toIpcError(err));
      });
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [busy, onClose]);

  const browse = useCallback(async () => {
    try {
      const picked = await pickGitExecutable(t("settings.browseTitle"));
      if (picked) {
        setPath(picked);
        setError(null);
      }
    } catch (err) {
      setError(toIpcError(err));
    }
  }, []);

  const save = useCallback(async () => {
    if (path === null) return;
    setBusy(true);
    setError(null);
    try {
      const stored = await settingsWrite({
        gitPath: path.trim() === "" ? null : path.trim(),
      });
      setPath(stored.gitPath ?? "");
      // Re-probe so the header badge reflects what was just applied.
      const env = await gitDetect().catch(() => null);
      onSaved(env);
    } catch (err) {
      setError(toIpcError(err));
    } finally {
      setBusy(false);
    }
  }, [path, onSaved]);

  const errorText = error ? localizeError(error) : null;
  const loading = path === null;

  return (
    <div
      className="modal-mask"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onClose();
      }}
    >
      <div className="modal modal-wide">
        <h3>{t("settings.title")}</h3>
        <p className="modal-lede">{t("settings.lede")}</p>

        <label className="field">
          <span>
            {t("settings.gitPath")}{" "}
            <span className="field-hint">{t("settings.gitPathHint")}</span>
          </span>
          <div className="field-row">
            <input
              value={path ?? ""}
              onChange={(event) => setPath(event.target.value)}
              placeholder={t("settings.gitPathPlaceholder")}
              spellCheck={false}
              autoComplete="off"
              disabled={busy || loading}
            />
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void browse()}
              disabled={busy || loading}
            >
              {t("settings.browse")}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => {
                setPath("");
                setError(null);
              }}
              disabled={busy || loading || path === ""}
            >
              {t("settings.usePath")}
            </button>
          </div>
        </label>

        <p className="settings-current">
          {gitEnv
            ? `${t("settings.current")} · ${gitEnv.version}${
                gitEnv.meetsMinimum ? "" : ` · ${t("git.belowMinimum")}`
              }`
            : t("git.undetected")}
        </p>

        {candidates.length > 0 && (
          <div className="candidate-block">
            <span className="candidate-title">{t("settings.detected")}</span>
            <ul className="candidate-list">
              {candidates.map((candidate) => (
                <li key={candidate.path}>
                  <button
                    type="button"
                    className={`candidate${path === candidate.path ? " is-active" : ""}`}
                    onClick={() => {
                      setPath(candidate.path);
                      setError(null);
                    }}
                    disabled={busy}
                    title={candidate.path}
                  >
                    <span className="candidate-path">{candidate.path}</span>
                    <span className="candidate-version">
                      {candidate.version}
                      {!candidate.meetsMinimum && (
                        <span className="candidate-old">
                          {t("settings.tooOld")}
                        </span>
                      )}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        )}

        {errorText && (
          <p className="modal-error">
            <strong>{errorText.message}</strong>
            {errorText.detail && errorText.detail !== errorText.message && (
              <span className="detail">{errorText.detail}</span>
            )}
            {errorText.hint && <span className="hint">{errorText.hint}</span>}
          </p>
        )}

        <div className="modal-actions">
          <button type="button" className="btn" onClick={onClose} disabled={busy}>
            {t("dialog.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void save()}
            disabled={busy || loading}
          >
            {busy ? t("dialog.working") : t("settings.save")}
          </button>
        </div>
      </div>
    </div>
  );
}
