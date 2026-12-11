import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { cn } from "../lib/utils";
import { fromConnectionMode } from "../lib/connectionMode";
import { networkNodeSettingKey } from "../lib/nodeNetwork";
import { settingsPath } from "../lib/settingsSections";
import { mapError } from "../lib/errors";
import { useNodeStatus, useStartHsd } from "../queries/node";
import { useHsdBundleDownload } from "../queries/hsdBundle";
import { useActiveProfile } from "../queries/wallet";
import { useSettingsStore } from "../stores/settings";
import { useUiStore } from "../stores/ui";
import { Button } from "./ui/Button";
import { HsdDownloadStatus } from "./ui/HsdDownloadStatus";

/** A node this computer runs: light mode (SPV) or a full node. */
export type LocalNodeMode = "local_spv" | "local_full";

/** What light mode gives and costs, said wherever it is offered. */
export const LIGHT_MODE_LIMITS =
  "About 150 MB and an hour or two to sync, then it sends like a full node. Name details trail the chain by a few hours, the node's peers can tell which addresses are yours, and Shakedex and Speed up are off.";

/** What a full node gives and costs. */
export const FULL_NODE_COST =
  "About 125 GB on disk and a day or more to sync; everything works and nothing is learned about your addresses.";

/** Where the choice between them is changed later. */
export const SWITCH_NODE_MODE_HELP =
  "Switch between them any time in Settings › Connections › Chain source.";

/**
 * Whether Namehold has an hsd to run here: one was found or downloaded, or a
 * program path is set. `undefined` until the backend answers (or when an
 * answer does not say), so nothing is claimed about hsd before then.
 */
export function useHsdHere(): boolean | undefined {
  const { data: node } = useNodeStatus();
  const hsdPath = useSettingsStore((s) => s.settings?.hsd_path);
  if (!node || typeof node.binary_found !== "boolean") return undefined;
  return node.binary_found || !!hsdPath?.trim();
}

/**
 * The connection settings that make this computer's `mode` node the wallet's:
 * the chain source, and the node mode under the active wallet's network's key
 * (spec 2026-10-24 R10), or the app-wide one with no wallet.
 */
export function localNodeSettings(
  mode: LocalNodeMode,
  profileNetwork: string | null,
): Record<string, string> {
  const { chain_source, node_mode } = fromConnectionMode(mode);
  return profileNetwork
    ? {
        chain_source: chain_source!,
        [networkNodeSettingKey("node_mode", profileNetwork)]: node_mode!,
      }
    : { chain_source: chain_source!, node_mode: node_mode! };
}

/**
 * The way on when sending needs a node and this computer has no hsd (spec
 * 2026-12-08 R7, R13): download Namehold's own hsd, use one you installed, or
 * connect a remote node. Light mode is the default node, with its limits said
 * and the full node one click away.
 *
 * - **Download** (or, when an hsd is here already, **Run a node here**):
 *   downloads after the secure window's confirmation, then makes this
 *   computer's node of the picked mode the wallet's (a second confirmation
 *   when that changes a setting) and starts it. A failure says why and
 *   offers to try again; nothing is saved until hsd is installed.
 * - **My own hsd**: Settings › Node, where its path goes.
 * - **Remote node**: Settings › Connections. Left out where a remote node is
 *   refused (`allowRemote` false, the exchange), which says why instead.
 *
 * `defaultMode` is light mode unless the place needs a full node.
 */
export function NodeSetupChoice({
  defaultMode = "local_spv",
  allowRemote = true,
  remoteRefusedWhy,
  lightNote,
  compact = false,
  testId = "node-setup-choice",
}: {
  defaultMode?: LocalNodeMode;
  allowRemote?: boolean;
  /** Said in place of the remote option when `allowRemote` is false. */
  remoteRefusedWhy?: string;
  /** A place-specific line under the light-mode option. */
  lightNote?: string;
  /** Tighter layout, for the readiness popover. */
  compact?: boolean;
  testId?: string;
}) {
  const navigate = useNavigate();
  const { data: node } = useNodeStatus();
  const { data: profile } = useActiveProfile();
  const saveAll = useSettingsStore((s) => s.saveAll);
  const showToast = useUiStore((s) => s.showToast);
  const setReadinessOpen = useUiStore((s) => s.setReadinessOpen);
  const download = useHsdBundleDownload();
  const start = useStartHsd();
  const hsdHere = useHsdHere();
  const [mode, setMode] = useState<LocalNodeMode>(defaultMode);
  const [busy, setBusy] = useState(false);

  const bundle = node?.bundle ?? null;
  const downloading = download.state.phase === "downloading";
  const canRunHere = hsdHere === true || bundle !== null;

  const go = (section: "node" | "connections") => {
    setReadinessOpen(false);
    navigate(settingsPath(section));
  };

  // Download if needed, then make this computer's node the wallet's and
  // start it. Every step that does not go through stops here, saving nothing
  // more.
  const runHere = async () => {
    setBusy(true);
    try {
      if (!hsdHere) {
        const installed = await download.start();
        if (!installed) return;
      }
      if (!(await saveAll(localNodeSettings(mode, profile?.network ?? null)))) return;
      const res = await start.mutateAsync();
      showToast(
        res?.connected ? "Node connected" : "Node starting: sending opens once it has synced.",
        "info",
      );
    } catch (e) {
      showToast(mapError(e), "error");
    } finally {
      setBusy(false);
    }
  };

  // Nothing is claimed about hsd or its download before the backend answers.
  if (!node || hsdHere === undefined) return null;

  const option = cn(
    "rounded border border-gray-200 bg-white text-left",
    compact ? "p-2 space-y-1" : "p-3 space-y-1.5",
  );
  const text = compact ? "text-[11px] text-gray-600" : "text-xs text-gray-600";
  const sizeMb = bundle ? Math.round(bundle.size / 1_000_000) : null;

  return (
    <div className={cn("space-y-2", compact && "text-xs")} data-testid={testId}>
      {/* 1. A node on this computer, Namehold's hsd when there is none. */}
      <div className={option} data-testid="node-setup-here">
        <div className="font-medium text-gray-900 text-sm">
          {hsdHere ? "Run a node on this computer" : "Download hsd from Namehold"}
        </div>
        {!hsdHere && (
          <div className={text}>
            {bundle
              ? `Namehold downloads hsd for this computer (about ${sizeMb} MB) from GitHub, checks it and runs it. Nothing to install.`
              : "Namehold has no hsd download for this system: install hsd yourself (npm i -g hsd), then come back."}
          </div>
        )}
        {canRunHere && (
          <fieldset className="space-y-1" disabled={busy || downloading}>
            <label className="flex items-start gap-2 text-sm">
              <input
                type="radio"
                name={`${testId}-mode`}
                checked={mode === "local_spv"}
                onChange={() => setMode("local_spv")}
                data-testid="node-setup-mode-spv"
                className="mt-1"
              />
              <span>
                Light mode{defaultMode === "local_spv" ? " (recommended)" : ""}
                <span className={cn("block", text)}>{LIGHT_MODE_LIMITS}</span>
                {lightNote && <span className={cn("block", text)}>{lightNote}</span>}
              </span>
            </label>
            <label className="flex items-start gap-2 text-sm">
              <input
                type="radio"
                name={`${testId}-mode`}
                checked={mode === "local_full"}
                onChange={() => setMode("local_full")}
                data-testid="node-setup-mode-full"
                className="mt-1"
              />
              <span>
                Full node{defaultMode === "local_full" ? " (recommended here)" : ""}
                <span className={cn("block", text)}>{FULL_NODE_COST}</span>
              </span>
            </label>
            <div className={text}>{SWITCH_NODE_MODE_HELP}</div>
          </fieldset>
        )}
        <HsdDownloadStatus
          state={download.state}
          onCancel={() => void download.cancel()}
          onRetry={() => void runHere()}
        />
        {canRunHere && download.state.phase !== "failed" && (
          <Button
            size="sm"
            onClick={() => void runHere()}
            disabled={busy || downloading || hsdHere === undefined}
            data-testid="node-setup-run"
          >
            {busy && !downloading
              ? "Starting…"
              : hsdHere
                ? mode === "local_spv"
                  ? "Start light mode"
                  : "Start full node"
                : `Download hsd and start ${mode === "local_spv" ? "light mode" : "a full node"}`}
          </Button>
        )}
      </div>

      {/* 2. An hsd the user installed. */}
      <div className={option} data-testid="node-setup-own">
        <div className="font-medium text-gray-900 text-sm">I have my own hsd</div>
        <div className={text}>
          Namehold finds an hsd from Homebrew, npm or nvm by itself; set the path of any other in
          Settings › Node.
        </div>
        <Button
          size="sm"
          variant="secondary"
          onClick={() => go("node")}
          data-testid="node-setup-own-button"
        >
          Open Settings › Node
        </Button>
      </div>

      {/* 3. A node somewhere else. */}
      <div className={option} data-testid="node-setup-remote">
        <div className="font-medium text-gray-900 text-sm">Connect a remote node</div>
        {allowRemote ? (
          <>
            <div className={text}>
              An hsd full node you run elsewhere, by its address and API key. It learns which
              addresses are yours; your keys stay here.
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => go("connections")}
              data-testid="node-setup-remote-button"
            >
              Open Settings › Connections
            </Button>
          </>
        ) : (
          <div className={text} data-testid="node-setup-remote-refused">
            {remoteRefusedWhy}
          </div>
        )}
      </div>
    </div>
  );
}
