import { hasMessage, tDynamic } from "../i18n";
import type { IpcError } from "./ipc";

export interface LocalizedError {
  /** Localized one-line summary, driven purely by the error code. */
  message: string;
  /** Localized actionable hint, when the code defines one. */
  hint: string | null;
  /** Raw backend / git text. Diagnostic only, never used for branching. */
  detail: string;
}

/**
 * Turns an IpcError into display-ready text.
 *
 * The UI branches on `code` only. `message` and `hint` coming from Rust are
 * English fallbacks and may be raw git stderr, so they are rendered as
 * technical detail instead of the primary label.
 */
export function localizeError(error: IpcError): LocalizedError {
  const messageKey = `errors.${error.code}.message`;
  const hintKey = `errors.${error.code}.hint`;

  return {
    // Every ErrCode has a message entry, so the fallback only guards against
    // a hand-edited catalogue.
    message: tDynamic(messageKey) || error.message || error.code,
    // Not every code has a hint; skip the lookup instead of warning about it.
    hint: hasMessage(hintKey) ? tDynamic(hintKey) : (error.hint ?? null),
    detail: error.message,
  };
}
