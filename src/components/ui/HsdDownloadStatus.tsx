import type { HsdDownload } from "../../queries/hsdBundle";
import { Button } from "./Button";

/** Bytes as MB with one decimal, the way the secure window shows the size. */
export function megabytes(bytes: number): string {
  return (bytes / 1_000_000).toFixed(1);
}

/**
 * The running download of Namehold's own hsd and its end (spec 2026-12-08
 * R7): a bar with the bytes received over the pinned size and Cancel while it
 * runs; why it failed and Try again when it failed; a line when it was
 * cancelled. Renders nothing while idle (the secure window is open, or
 * nothing started) and once installed.
 */
export function HsdDownloadStatus({
  state,
  onCancel,
  onRetry,
}: {
  state: HsdDownload;
  onCancel: () => void;
  onRetry: () => void;
}) {
  if (state.phase === "downloading") {
    const total = state.total ?? 0;
    const pct = total > 0 ? Math.min(100, Math.floor((state.received / total) * 100)) : 0;
    return (
      <div className="space-y-1.5" data-testid="hsd-download-progress">
        <div
          className="h-1.5 w-full rounded-full bg-gray-200 overflow-hidden"
          role="progressbar"
          aria-label="Downloading hsd"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={pct}
        >
          <div className="h-full bg-blue-500 transition-all" style={{ width: `${pct}%` }} />
        </div>
        <div className="flex items-center justify-between gap-2 text-xs text-gray-600">
          <span>
            Downloading hsd · {megabytes(state.received)}
            {total > 0 ? ` of ${megabytes(total)} MB` : " MB"}
          </span>
          <Button
            size="sm"
            variant="secondary"
            onClick={onCancel}
            data-testid="hsd-download-cancel"
          >
            Cancel
          </Button>
        </div>
      </div>
    );
  }
  if (state.phase === "failed") {
    return (
      <div
        className="space-y-2 text-xs text-red-700 bg-red-50 border border-red-200 rounded p-2"
        role="alert"
        data-testid="hsd-download-failed"
      >
        <div className="break-words">hsd was not installed: {state.error}</div>
        <Button size="sm" variant="secondary" onClick={onRetry} data-testid="hsd-download-retry">
          Try again
        </Button>
      </div>
    );
  }
  if (state.phase === "cancelled") {
    return (
      <div className="text-xs text-gray-600" data-testid="hsd-download-cancelled">
        Download cancelled. Nothing was kept.
      </div>
    );
  }
  return null;
}
