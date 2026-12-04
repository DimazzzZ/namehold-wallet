/** One reading of the node's `verificationprogress` (0..1) and when it was taken (ms). */
export type SyncSample = { progress: number; at: number };

/** The window the rate is read from: older samples describe another phase of the sync. */
export const RATE_WINDOW_MS = 10 * 60_000;

/** At or above this the node is at the tip: nothing left to estimate. */
const TIP = 0.9999;

/**
 * How long the node's sync may still take, from the recent rate of its
 * `verificationprogress`, or null when there is nothing honest to say: fewer
 * than two samples, progress that does not rise over the window, or the tip
 * reached. hsd 8.0.0 reports `headers` equal to `blocks`, so blocks left
 * cannot be counted; progress is the one figure that moves towards the end.
 */
export function syncEtaText(samples: SyncSample[]): string | null {
  if (samples.length < 2) return null;
  const newest = samples[samples.length - 1];
  if (newest.progress >= TIP) return null;
  const recent = samples.filter((s) => newest.at - s.at <= RATE_WINDOW_MS);
  const oldest = recent[0];
  const gained = newest.progress - oldest.progress;
  const ms = newest.at - oldest.at;
  if (gained <= 0 || ms <= 0) return null;
  const minutes = ((1 - newest.progress) / gained) * (ms / 60_000);
  if (minutes < 90) return `~${Math.max(1, Math.round(minutes))} min left (estimate)`;
  return `~${Math.round(minutes / 60)} h left (estimate)`;
}
