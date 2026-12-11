import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import { useNodeStatus, type NodeStatus } from "../../queries/node";
import { useHsdBundleDownload, useRemoveHsdBundle } from "../../queries/hsdBundle";
import { useUiStore } from "../../stores/ui";
import { useSettingsStore } from "../../stores/settings";
import { Button } from "../ui/Button";
import { HsdDownloadStatus, megabytes } from "../ui/HsdDownloadStatus";
import { GuideLink } from "../help/GuideLink";

/** The hsd version of a bundle id (`8.0.0-1` → `8.0.0`). */
export function hsdVersionOfBundle(id: string): string {
  return id.split("-")[0] ?? id;
}

/**
 * Which hsd runs, in the words of spec 2026-12-08 R14: Namehold's download,
 * the configured program, or one found on this computer. `null` when none is
 * there (or the backend is older and does not say).
 */
export function hsdInUseText(status: NodeStatus | undefined): string | null {
  switch (status?.binary_source) {
    case "bundled":
      return status.installed_bundle
        ? `hsd ${hsdVersionOfBundle(status.installed_bundle.id)}, downloaded by Namehold`
        : "hsd downloaded by Namehold";
    case "configured":
      return `hsd at ${status.binary}`;
    case "system":
      return "hsd found on this computer";
    default:
      return null;
  }
}

/**
 * Settings › Node: the two places hsd can come from (spec 2026-12-08 R7, R8,
 * R14). "Namehold's own hsd" downloads, updates and removes the bundle this
 * version pins; "My own hsd" holds the program path field (`pathField`).
 * Neither is a setting of its own: the order of R8 decides which runs (a
 * configured path, else the download, else an hsd found here) and the card
 * that runs is marked "In use". To go back from the download to an hsd found
 * on this computer, remove the download.
 */
export function HsdSourceChoice({
  hsdPathConfigured,
  pathField,
}: {
  hsdPathConfigured: boolean;
  pathField: ReactNode;
}) {
  const { data: status } = useNodeStatus();
  const download = useHsdBundleDownload();
  const remove = useRemoveHsdBundle();
  const showToast = useUiStore((s) => s.showToast);

  const source = status?.binary_source;
  const bundle = status?.bundle ?? null;
  const installed = status?.installed_bundle ?? null;
  const downloading = download.state.phase === "downloading";

  const onDownload = async () => {
    const done = await download.start();
    if (done?.downloaded) showToast("hsd downloaded and checked", "success");
    else if (done)
      showToast("hsd checked: every file is as downloaded, nothing to fetch", "success");
  };
  const onRemove = async () => {
    try {
      await remove.mutateAsync();
      download.reset();
      showToast("Downloaded hsd removed. The chain data was not touched.", "success");
    } catch (e) {
      showToast(`Could not remove hsd: ${e instanceof Error ? e.message : String(e)}`, "error");
    }
  };

  const card = (active: boolean) =>
    cn(
      "rounded border p-3 space-y-2",
      active ? "border-blue-500 bg-blue-50/40" : "border-gray-200",
    );
  const inUse = (
    <span className="text-xs font-medium text-blue-700" data-testid="hsd-source-in-use">
      In use
    </span>
  );

  return (
    <div className="space-y-2" data-testid="hsd-source-choice">
      <div className="flex items-baseline justify-between gap-2">
        <div className="text-sm font-medium text-gray-700">Which hsd runs the node</div>
        <GuideLink slug="run-a-node" />
      </div>
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {/* Namehold's own hsd: the pinned download. */}
        <div className={card(source === "bundled")} data-testid="hsd-source-bundled">
          <div className="flex items-center justify-between gap-2">
            <h4 className="text-sm font-semibold text-gray-900">Namehold&apos;s own hsd</h4>
            {source === "bundled" && inUse}
          </div>
          {installed ? (
            <div className="text-xs text-gray-600">
              hsd {hsdVersionOfBundle(installed.id)}, downloaded by Namehold and checked before each
              start.
              {!installed.current && bundle && (
                <> This version of Namehold brings hsd {hsdVersionOfBundle(bundle.id)}.</>
              )}
              {source === "configured" && <> Not used while a program path is set.</>}
            </div>
          ) : bundle ? (
            <div className="text-xs text-gray-600">
              Namehold downloads hsd {hsdVersionOfBundle(bundle.id)} for this computer (about{" "}
              {Math.round(bundle.size / 1_000_000)} MB) from GitHub, checks it against the hash this
              version carries, and runs it. Nothing to install yourself.
            </div>
          ) : (
            <div className="text-xs text-gray-600">
              Namehold has no hsd download for this system. Install hsd yourself.
            </div>
          )}
          <HsdDownloadStatus
            state={download.state}
            onCancel={() => void download.cancel()}
            onRetry={() => void onDownload()}
          />
          <div className="flex flex-wrap gap-2">
            {bundle && !installed && download.state.phase !== "failed" && (
              <Button
                size="sm"
                onClick={() => void onDownload()}
                disabled={downloading}
                data-testid="hsd-download-button"
              >
                Download hsd ({megabytes(bundle.size)} MB)
              </Button>
            )}
            {bundle && installed && !installed.current && (
              <Button
                size="sm"
                onClick={() => void onDownload()}
                disabled={downloading}
                data-testid="hsd-update-button"
              >
                Update hsd
              </Button>
            )}
            {bundle && installed?.current && download.state.phase !== "failed" && (
              // R10: a start refused with "changed on disk" asks for the
              // download again; the backend keeps a bundle that still checks
              // out and replaces one that does not.
              <Button
                size="sm"
                variant="secondary"
                onClick={() => void onDownload()}
                disabled={downloading}
                data-testid="hsd-redownload-button"
              >
                Download hsd again
              </Button>
            )}
            {installed && (
              <Button
                size="sm"
                variant="secondary"
                onClick={() => void onRemove()}
                disabled={downloading || remove.isPending}
                data-testid="hsd-remove-button"
              >
                {remove.isPending ? "Removing…" : "Remove downloaded hsd"}
              </Button>
            )}
          </div>
        </div>

        {/* My own hsd: the program path, or one found on this computer. */}
        <div
          className={card(source === "configured" || source === "system")}
          data-testid="hsd-source-own"
        >
          <div className="flex items-center justify-between gap-2">
            <h4 className="text-sm font-semibold text-gray-900">My own hsd</h4>
            {(source === "configured" || source === "system") && inUse}
          </div>
          {pathField}
          {source === "bundled" && !hsdPathConfigured && (
            <div className="text-xs text-gray-600">
              Namehold&apos;s own hsd runs ahead of one found on this computer. To run yours, set
              its path above or remove the download.
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * Settings › Connections, a node on this computer picked and no hsd here
 * (spec 2026-12-08 R7, R13): the three ways on, under the chain source.
 * Download fetches Namehold's hsd (the choice itself is saved with the form,
 * as every other connection setting); "My own hsd" opens the Node section
 * where its path goes; "Remote node" switches the chain source to one.
 */
export function NoHsdForLocalNode({
  onOwn,
  onRemote,
}: {
  onOwn: () => void;
  onRemote: () => void;
}) {
  const { data: status } = useNodeStatus();
  const hsdPath = useSettingsStore((s) => s.settings?.hsd_path);
  const download = useHsdBundleDownload();
  const showToast = useUiStore((s) => s.showToast);
  if (!status || status.binary_found || hsdPath?.trim() || download.state.phase === "done") {
    return null;
  }
  const bundle = status.bundle ?? null;
  const downloading = download.state.phase === "downloading";
  const onDownload = async () => {
    if (await download.start()) showToast("hsd downloaded and checked", "success");
  };
  return (
    <div
      className="rounded border border-amber-200 bg-amber-50 p-3 space-y-2 text-xs text-amber-900"
      data-testid="connections-no-hsd"
    >
      <div>
        This computer has no hsd to run that node. Download Namehold&apos;s, use your own, or
        connect a remote node:
      </div>
      <HsdDownloadStatus
        state={download.state}
        onCancel={() => void download.cancel()}
        onRetry={() => void onDownload()}
      />
      <div className="flex flex-wrap gap-2">
        {bundle && download.state.phase !== "failed" && (
          <Button
            size="sm"
            onClick={() => void onDownload()}
            disabled={downloading}
            data-testid="connections-download-hsd"
          >
            Download hsd ({megabytes(bundle.size)} MB)
          </Button>
        )}
        <Button size="sm" variant="secondary" onClick={onOwn} data-testid="connections-own-hsd">
          I have my own hsd
        </Button>
        <Button
          size="sm"
          variant="secondary"
          onClick={onRemote}
          disabled={downloading}
          data-testid="connections-remote-node"
        >
          Use a remote node
        </Button>
      </div>
      {!bundle && <div>Namehold has no hsd download for this system: install hsd yourself.</div>}
    </div>
  );
}
