/** One reading of the node's height and when it was taken (ms). */
export type SyncSample = { height: number; at: number };

/** The window the sync rate is read from: older samples describe another phase of the sync. */
const RATE_WINDOW_MS = 10 * 60_000;

/**
 * How long the node's sync may still take, from its recent rate, or null when
 * there is nothing honest to say: fewer than two samples, no tip height, a
 * height that does not rise, or the tip reached.
 */
export function syncEtaText(samples: SyncSample[], headers: number | null): string | null {
  if (headers == null || samples.length < 2) return null;
  const newest = samples[samples.length - 1];
  const recent = samples.filter((s) => newest.at - s.at <= RATE_WINDOW_MS);
  const oldest = recent[0];
  const blocks = newest.height - oldest.height;
  const ms = newest.at - oldest.at;
  const left = headers - newest.height;
  if (blocks <= 0 || ms <= 0 || left <= 0) return null;
  const minutes = (left / blocks) * (ms / 60_000);
  if (minutes < 90) return `~${Math.max(1, Math.round(minutes))} min left (estimate)`;
  return `~${Math.round(minutes / 60)} h left (estimate)`;
}
