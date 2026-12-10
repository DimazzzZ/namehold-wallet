import { useCallback, useEffect, useRef, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "../lib/invoke";
import { isUserRejected } from "../lib/errors";

/** The event `install_bundled_hsd` reports its progress on (spec 2026-12-08 R7). */
export const HSD_BUNDLE_PROGRESS_EVENT = "hsd-bundle-progress";

/** What `install_bundled_hsd` returns: the installed bundle's id and folder. */
export interface InstalledHsdBundle {
  id: string;
  path: string;
  /** `false` when the bundle was already installed and still checked out. */
  downloaded: boolean;
}

/**
 * Where a download of Namehold's own hsd stands:
 * - `idle`: nothing running (also after the user declined in the secure window);
 * - `downloading`: confirmed and running, `received` of `total` bytes;
 * - `cancelled`: stopped by Cancel, the partial file removed;
 * - `failed`: stopped by an error, `error` says which;
 * - `done`: installed and checked.
 */
export type HsdDownload =
  | { phase: "idle" }
  | { phase: "downloading"; received: number; total: number | null }
  | { phase: "cancelled" }
  | { phase: "failed"; error: string }
  | { phase: "done"; bundle: InstalledHsdBundle };

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Download, check and install the hsd bundle this version pins (R5 to R7).
 * `start` resolves with the installed bundle, or `null` when nothing was
 * installed (declined, cancelled or failed; `state` says which). A failure
 * keeps the caller's screen where it was: it reads `state` and offers
 * `start` again.
 */
export function useHsdBundleDownload() {
  const qc = useQueryClient();
  const [state, setState] = useState<HsdDownload>({ phase: "idle" });
  // Cancel and a declined confirmation both come back as UserRejected: this
  // tells them apart.
  const cancelled = useRef(false);
  const running = useRef(false);

  const start = useCallback(async (): Promise<InstalledHsdBundle | null> => {
    if (running.current) return null;
    running.current = true;
    cancelled.current = false;
    // Without the listener the bar does not move; the download still works.
    const stop = await listen<{ received: number; total: number }>(
      HSD_BUNDLE_PROGRESS_EVENT,
      ({ payload }) => {
        if (!cancelled.current) {
          setState({ phase: "downloading", received: payload.received, total: payload.total });
        }
      },
    ).catch(() => undefined);
    try {
      const bundle = await invoke<InstalledHsdBundle>("install_bundled_hsd");
      setState({ phase: "done", bundle });
      qc.invalidateQueries({ queryKey: ["node-status"] });
      return bundle;
    } catch (e) {
      if (cancelled.current) setState({ phase: "cancelled" });
      else if (isUserRejected(e)) setState({ phase: "idle" });
      else setState({ phase: "failed", error: errorText(e) });
      return null;
    } finally {
      stop?.();
      running.current = false;
    }
  }, [qc]);

  const cancel = useCallback(async () => {
    cancelled.current = true;
    await invoke("cancel_bundled_hsd_download");
  }, []);

  // A screen that goes away mid-download stops it: nobody would see it end.
  useEffect(
    () => () => {
      if (running.current) void invoke("cancel_bundled_hsd_download").catch(() => undefined);
    },
    [],
  );

  return { state, start, cancel, reset: () => setState({ phase: "idle" }) };
}

/** Remove the downloaded hsd (R14); refused by the backend while a node runs. */
export function useRemoveHsdBundle() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => invoke("remove_bundled_hsd"),
    onSettled: () => qc.invalidateQueries({ queryKey: ["node-status"] }),
  });
}
