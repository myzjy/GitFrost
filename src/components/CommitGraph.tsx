import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { t, useLocale } from "../i18n";
import { localizeError } from "../lib/errors";
import {
  historyPage,
  toIpcError,
  type CommitNode,
  type IpcError,
} from "../lib/ipc";
import { formatAbsolute, formatRelative } from "../lib/time";

/** Fixed row height: virtualization and canvas geometry both depend on it. */
const ROW_HEIGHT = 30;
const LANE_WIDTH = 14;
const GUTTER_PADDING = 10;
const PAGE_SIZE = 200;
/** Lanes past this width are clamped: a 30-lane merge wall is unreadable anyway. */
const MAX_VISIBLE_LANES = 8;
/** Start fetching the next page before the user hits the bottom. */
const LOAD_AHEAD_PX = 400;

/**
 * Lane palette. Colours are indexed by the backend's per-branch colour index,
 * never by column, so a branch keeps its colour while scrolling.
 */
const LANE_COLORS = [
  "#7dd3fc",
  "#a78bfa",
  "#4ade80",
  "#fbbf24",
  "#f472b6",
  "#38bdf8",
  "#2dd4bf",
  "#c084fc",
];

function colorOf(index: number): string {
  return LANE_COLORS[index % LANE_COLORS.length];
}

function laneX(lane: number): number {
  const clamped = Math.min(Math.max(lane, 0), MAX_VISIBLE_LANES - 1);
  return GUTTER_PADDING + clamped * LANE_WIDTH + LANE_WIDTH / 2;
}

interface CommitGraphProps {
  path: string;
  /** Changes when HEAD moves (branch switch), which invalidates the whole list. */
  headShort: string | null;
  /** Offered through the row context menu; omitted when writes are disabled. */
  onCherryPick?: (oid: string, shortOid: string) => void;
  /**
   * Opens the interactive rebase dialog with this commit as the new base, i.e.
   * replay everything after it. Omitted when writes are disabled.
   */
  onRebaseFrom?: (oid: string, shortOid: string) => void;
}

export default function CommitGraph({
  path,
  headShort,
  onCherryPick,
  onRebaseFrom,
}: CommitGraphProps) {
  const [rows, setRows] = useState<CommitNode[]>([]);
  const [maxLanes, setMaxLanes] = useState(1);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  // Row context menu, positioned in viewport coordinates: the list itself scrolls
  // inside an overflow container, so an absolutely positioned menu would be
  // clipped by it.
  const [menu, setMenu] = useState<{
    x: number;
    y: number;
    row: CommitNode;
  } | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(420);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  // Mirrors of state used inside callbacks: reading state there would either
  // capture a stale value or re-create the callback on every scroll event.
  const nextOffsetRef = useRef(0);
  const hasMoreRef = useRef(false);
  const loadingRef = useRef(false);
  const generationRef = useRef(0);

  const locale = useLocale();

  const load = useCallback(
    async (mode: "reset" | "append") => {
      // An append may not overlap another append, but a reset always wins: it
      // bumps the generation, so the in-flight page is dropped on arrival.
      if (mode === "append" && (loadingRef.current || !hasMoreRef.current)) return;

      if (mode === "reset") generationRef.current += 1;
      const generation = generationRef.current;
      const offset = mode === "reset" ? 0 : nextOffsetRef.current;

      loadingRef.current = true;
      setLoading(true);
      setError(null);

      try {
        const page = await historyPage(path, offset, PAGE_SIZE);
        // A branch switch during the request wins: drop this page silently.
        if (generation !== generationRef.current) return;

        setRows((prev) =>
          mode === "reset" ? page.commits : [...prev, ...page.commits],
        );
        nextOffsetRef.current = page.nextOffset;
        hasMoreRef.current = page.hasMore;
        setHasMore(page.hasMore);
        setMaxLanes((prev) =>
          Math.max(mode === "reset" ? 1 : prev, page.maxLanes || 1),
        );
        if (mode === "reset") setSelected(page.head);
      } catch (err) {
        if (generation === generationRef.current) setError(toIpcError(err));
      } finally {
        // Only the newest request owns the flags; an older one would otherwise
        // clear them while the newer request is still in flight.
        if (generation === generationRef.current) {
          setLoading(false);
          loadingRef.current = false;
        }
      }
    },
    [path],
  );

  // Reload from the tip whenever the repository or HEAD changes.
  useEffect(() => {
    setRows([]);
    nextOffsetRef.current = 0;
    hasMoreRef.current = true;
    setHasMore(true);
    setMaxLanes(1);
    setSelected(null);
    setScrollTop(0);
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
    void load("reset");
  }, [path, headShort, load]);

  useLayoutEffect(() => {
    const element = scrollRef.current;
    if (!element) return;

    const measure = () => setViewportHeight(element.clientHeight || 420);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const handleScroll = useCallback(() => {
    const element = scrollRef.current;
    if (!element) return;

    setScrollTop(element.scrollTop);
    const nearBottom =
      element.scrollTop + element.clientHeight >=
      element.scrollHeight - LOAD_AHEAD_PX;
    if (nearBottom && hasMoreRef.current && !loadingRef.current) {
      void load("append");
    }
  }, [load]);

  const lanes = Math.min(MAX_VISIBLE_LANES, Math.max(1, maxLanes));
  const gutterWidth = lanes * LANE_WIDTH + GUTTER_PADDING * 2;

  const startIndex = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - 3);
  const endIndex = Math.min(
    rows.length,
    startIndex + Math.ceil(viewportHeight / ROW_HEIGHT) + 8,
  );
  const visible = rows.slice(startIndex, endIndex);

  // Canvas is only as tall as the viewport and follows the scroll offset, so a
  // 100k-commit history never allocates a giant bitmap.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const dpr = window.devicePixelRatio || 1;
    const width = gutterWidth;
    const height = Math.max(viewportHeight, ROW_HEIGHT);

    canvas.width = Math.floor(width * dpr);
    canvas.height = Math.floor(height * dpr);
    canvas.style.width = `${width}px`;
    canvas.style.height = `${height}px`;
    canvas.style.transform = `translateY(${scrollTop}px)`;

    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);

    for (let index = startIndex; index < endIndex; index += 1) {
      const row = rows[index];
      if (!row) continue;
      drawRow(ctx, row, index * ROW_HEIGHT - scrollTop + ROW_HEIGHT / 2);
    }
  }, [rows, scrollTop, viewportHeight, gutterWidth, startIndex, endIndex]);

  const errorText = error ? localizeError(error) : null;

  // Any interaction outside the menu dismisses it, including scrolling the list:
  // a menu anchored to a row that just moved is worse than no menu.
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    window.addEventListener("click", close);
    window.addEventListener("scroll", close, true);
    window.addEventListener("keydown", close);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("keydown", close);
    };
  }, [menu]);

  return (
    <section className="panel graph-panel">
      <div className="graph-head">
        <h2>{t("graph.title")}</h2>
        <span className="graph-status">
          {loading && t("graph.loading")}
          {!loading && hasMore && t("graph.olderHint")}
          {!loading && !hasMore && rows.length > 0 && t("graph.end")}
        </span>
      </div>

      {errorText ? (
        <p className="alert">
          <strong>{errorText.message}</strong>
          {errorText.detail && errorText.detail !== errorText.message && (
            <span className="detail">{errorText.detail}</span>
          )}
          {errorText.hint && <span className="hint">{errorText.hint}</span>}
        </p>
      ) : null}

      {!errorText && rows.length === 0 && !loading ? (
        <p className="graph-empty">{t("graph.empty")}</p>
      ) : null}

      <div
        className="graph-scroll"
        ref={scrollRef}
        onScroll={handleScroll}
        style={{ display: errorText ? "none" : undefined }}
      >
        <div
          className="graph-track"
          style={{
            height: rows.length * ROW_HEIGHT,
            ["--gutter" as string]: `${gutterWidth}px`,
          }}
        >
          <canvas className="graph-lanes" ref={canvasRef} aria-hidden="true" />
          <div
            className="graph-rows"
            style={{ transform: `translateY(${startIndex * ROW_HEIGHT}px)` }}
          >
            {visible.map((row) => (
              <div
                key={row.oid}
                className={`graph-row${row.oid === selected ? " is-selected" : ""}`}
                style={{ height: ROW_HEIGHT }}
                role="button"
                tabIndex={0}
                onClick={() => setSelected(row.oid)}
                onContextMenu={(event) => {
                  if (!onCherryPick && !onRebaseFrom) return;
                  event.preventDefault();
                  // Keep the menu inside the window: a right click on the last row
                  // would otherwise open it below the viewport.
                  setMenu({
                    x: Math.min(event.clientX, window.innerWidth - 260),
                    y: Math.min(event.clientY, window.innerHeight - 110),
                    row,
                  });
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    setSelected(row.oid);
                  }
                }}
                title={`${row.shortOid} · ${row.authorEmail}`}
              >
                <span className="graph-sha">{row.shortOid}</span>
                <span className="graph-main">
                  {row.refs.length > 0 && (
                    <span className="graph-refs">
                      {row.refs.map((ref) => (
                        <span
                          key={`${ref.kind}:${ref.name}`}
                          className={`ref-chip ref-${ref.kind}`}
                          title={ref.name}
                        >
                          {ref.name}
                        </span>
                      ))}
                    </span>
                  )}
                  <span className="graph-subject">
                    {row.summary || t("graph.noSubject")}
                  </span>
                </span>
                <span className="graph-author">{row.authorName}</span>
                <span
                  className="graph-time"
                  title={formatAbsolute(row.authorTime, locale)}
                >
                  {formatRelative(row.authorTime, locale)}
                </span>
              </div>
            ))}
          </div>
        </div>
      </div>

      {menu && (onCherryPick || onRebaseFrom) && (
        <div
          className="graph-menu"
          style={{ left: menu.x, top: menu.y }}
          role="menu"
        >
          {onCherryPick && (
            <button
              type="button"
              className="graph-menu-item"
              role="menuitem"
              onClick={() => {
                onCherryPick(menu.row.oid, menu.row.shortOid);
                setMenu(null);
              }}
            >
              {t("graph.cherryPick", { short: menu.row.shortOid })}
            </button>
          )}
          {/* Rebasing from the HEAD row would replay nothing: the range is empty. */}
          {onRebaseFrom && !menu.row.isHead && (
            <button
              type="button"
              className="graph-menu-item"
              role="menuitem"
              onClick={() => {
                onRebaseFrom(menu.row.oid, menu.row.shortOid);
                setMenu(null);
              }}
            >
              {t("graph.rebaseFrom", { short: menu.row.shortOid })}
            </button>
          )}
        </div>
      )}
    </section>
  );
}

/**
 * Draws one row: edges first, then pass-through lanes, then the commit dot on
 * top so the dot always punches through the lines behind it.
 */
function drawRow(
  ctx: CanvasRenderingContext2D,
  row: CommitNode,
  y: number,
): void {
  const targetLanes = new Set(row.edges.map((edge) => edge.toLane));

  for (const edge of row.edges) {
    if (edge.fromLane >= MAX_VISIBLE_LANES && edge.toLane >= MAX_VISIBLE_LANES) {
      continue;
    }
    const x1 = laneX(edge.fromLane);
    const x2 = laneX(edge.toLane);
    ctx.beginPath();
    ctx.strokeStyle = colorOf(edge.colorIndex);
    ctx.globalAlpha = edge.isMerge ? 0.72 : 0.9;
    ctx.lineWidth = edge.isMerge ? 1.4 : 1.8;
    ctx.moveTo(x1, y);
    if (x1 === x2) {
      ctx.lineTo(x2, y + ROW_HEIGHT);
    } else {
      const mid = y + ROW_HEIGHT / 2;
      ctx.bezierCurveTo(x1, mid, x2, mid, x2, y + ROW_HEIGHT);
    }
    ctx.stroke();
  }

  for (const slot of row.below) {
    if (slot.lane >= MAX_VISIBLE_LANES || targetLanes.has(slot.lane)) continue;
    const x = laneX(slot.lane);
    ctx.beginPath();
    ctx.strokeStyle = colorOf(slot.colorIndex);
    ctx.globalAlpha = 0.5;
    ctx.lineWidth = 1.4;
    ctx.moveTo(x, y);
    ctx.lineTo(x, y + ROW_HEIGHT);
    ctx.stroke();
  }

  ctx.globalAlpha = 1;

  const cx = laneX(row.lane);
  ctx.beginPath();
  ctx.fillStyle = "#0b1016";
  ctx.arc(cx, y, row.isHead ? 5 : 4.2, 0, Math.PI * 2);
  ctx.fill();

  ctx.beginPath();
  ctx.fillStyle = colorOf(row.colorIndex);
  ctx.arc(cx, y, row.isHead ? 3.6 : 3, 0, Math.PI * 2);
  ctx.fill();

  if (row.isHead) {
    ctx.beginPath();
    ctx.globalAlpha = 0.45;
    ctx.strokeStyle = colorOf(row.colorIndex);
    ctx.lineWidth = 1.4;
    ctx.arc(cx, y, 6.4, 0, Math.PI * 2);
    ctx.stroke();
    ctx.globalAlpha = 1;
  }
}
