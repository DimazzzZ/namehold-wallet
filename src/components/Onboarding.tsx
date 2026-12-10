import { useQueryClient } from "@tanstack/react-query";
import { useSettingsStore } from "../stores/settings";
import { AddWalletForm } from "./AddWalletForm";
import { useState } from "react";
import { cn } from "../lib/utils";
import { Button } from "./ui/Button";
import { useNodeConnectionCheck } from "../hooks/useNodeConnectionCheck";
import { useNodeStatus } from "../queries/node";
import { fromConnectionMode } from "../lib/connectionMode";
import { boolToSetting } from "../lib/settingsBool";
import { AllowRemoteBroadcastToggle } from "./ui/AllowRemoteBroadcastToggle";
import { NetworkSelect } from "./ui/NetworkSelect";
import { RemoteNodeFields } from "./ui/RemoteNodeFields";
import { HsdDownloadStatus } from "./ui/HsdDownloadStatus";
import { useHsdBundleDownload } from "../queries/hsdBundle";
import type { WalletNetwork } from "../types";

/**
 * Wallet-first, non-custodial onboarding (first run, zero profiles).
 *
 * Secrets never touch React: creating or importing a wallet hands off to the
 * Rust-owned secure window. This screen is just the welcome chrome around the
 * shared `AddWalletForm`; on success it marks onboarding complete.
 */
export function Onboarding() {
  const qc = useQueryClient();
  const saveAll = useSettingsStore((s) => s.saveAll);
  const [step, setStep] = useState<"connection" | "wallet">("connection");
  // G1: the network selected on the connection step is the ground truth the
  // "Test connection" probe uses (before any wallet profile exists) AND the
  // default the wallet-creation step should honour, so both screens stay in
  // agreement about which chain the user is setting up.
  const [selectedNetwork, setSelectedNetwork] = useState<WalletNetwork>("mainnet");

  const finish = async () => {
    await saveAll({ onboarding_complete: "true" });
    qc.invalidateQueries({ queryKey: ["wallet"] });
    qc.invalidateQueries({ queryKey: ["read"] });
  };

  if (step === "connection") {
    return (
      <ConnectionChoice
        network={selectedNetwork}
        onNetworkChange={setSelectedNetwork}
        onNext={() => setStep("wallet")}
      />
    );
  }

  return (
    <div className="flex h-screen items-center justify-center bg-gray-100 p-6">
      <div className="bg-white rounded-lg shadow-lg max-w-lg w-full p-8">
        <h1 className="text-2xl font-bold text-gray-900 mb-2">Welcome to Namehold</h1>
        <p className="text-gray-500 mb-6">
          A non-custodial wallet for moving and managing Handshake names. Your keys never leave this
          device, and your recovery phrase is only ever shown in a secure window.
        </p>
        <AddWalletForm defaultLabel="Primary" defaultNetwork={selectedNetwork} onDone={finish} />
      </div>
    </div>
  );
}

/**
 * First-run connection choice: "How do you want to connect?"
 * Four cards of one size: Light mode (SPV, recommended: light, with its limits
 * said and the full node a setting away), Local full node,
 * Remote node, and no node at all (read-only). Three of them save and move
 * on at a click; Remote node opens its form under the cards, since it needs
 * an address and a successful test first. Nothing is marked as chosen until
 * the user picks.
 * Persists chain_source and node_mode (and the node URL, API key and
 * remote-send choice for a remote node), then advances to wallet creation.
 *
 * A local full node and light mode both run hsd on this computer. When none
 * is found and Namehold has a download of its own hsd for this system (spec
 * 2026-12-08 R13), picking either one downloads it first, after the user
 * confirms it in the secure window, and saves the choice only once it is
 * installed. The download shows its progress and Cancel; a failure says why,
 * keeps the choices open and offers to try again; the read-only and remote
 * choices stay available throughout. A line under the cards saves a node
 * choice without the download, for someone who installs hsd themselves.
 * Without a download for this system the screen says hsd is to be installed,
 * and where Namehold cannot run a node at all it turns both choices off and
 * lists them after the two that work, rather than let the user pick one that
 * cannot.
 */
function ConnectionChoice({
  network,
  onNetworkChange,
  onNext,
}: {
  network: WalletNetwork;
  onNetworkChange: (n: WalletNetwork) => void;
  onNext: () => void;
}) {
  const saveAll = useSettingsStore((s) => s.saveAll);
  const [remoteOpen, setRemoteOpen] = useState(false);
  const [remoteUrl, setRemoteUrl] = useState("");
  const [remoteApiKey, setRemoteApiKey] = useState("");
  const [allowRemoteBroadcast, setAllowRemoteBroadcast] = useState(false);
  const probe = useNodeConnectionCheck();
  const [saveError, setSaveError] = useState<string | null>(null);
  // Known only once the backend answers: until then nothing is claimed.
  const { data: node } = useNodeStatus();
  const ownNodeUnsupported = node?.own_node_supported === false;
  const hsdMissing = !ownNodeUnsupported && node?.binary_found === false;
  // The hsd Namehold downloads for this system, when there is none here.
  const offer = hsdMissing ? (node?.bundle ?? null) : null;
  const download = useHsdBundleDownload();
  const [downloadFor, setDownloadFor] = useState<"local_full" | "local_spv" | null>(null);
  const downloading = download.state.phase === "downloading";
  const hsdNote = offer ? (
    <p className="text-xs text-gray-700 mt-2" data-testid="hsd-download-note">
      Namehold downloads hsd for this (about {Math.round(offer.size / 1_000_000)} MB).
    </p>
  ) : hsdMissing ? (
    <p className="text-xs text-amber-800 mt-2">
      hsd is not installed on this computer. This choice runs hsd, which you install yourself (
      <code>npm i -g hsd</code>). Until it is there, the wallet only reads, from the explorer, and
      cannot send.
    </p>
  ) : null;
  // What a card that needs a node of our own says where there cannot be one:
  // one line in place of the description of a choice nobody can make.
  const unavailable = <p className="text-xs text-gray-600 mt-1">Not available on this system</p>;

  // The connection settings are protected (lib/protectedSettings.ts): a
  // change is saved only once the user confirms it in the secure window. A
  // declined confirmation saves nothing and keeps this step open. The backend
  // can also refuse a value; this screen has no toast host, so it says why here.
  const save = async (settings: Record<string, string>) => {
    setSaveError(null);
    try {
      if (await saveAll(settings)) onNext();
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
    }
  };

  // A node choice with no hsd here: download Namehold's own first (R13), and
  // save the choice only once it is installed. A declined confirmation, a
  // cancel or a failure saves nothing and leaves every choice open.
  const selectNode = async (mode: "local_full" | "local_spv") => {
    if (!offer) return save(fromConnectionMode(mode));
    setSaveError(null);
    setDownloadFor(mode);
    if (await download.start()) await save(fromConnectionMode(mode));
  };

  const selectLocal = () => selectNode("local_full");

  const selectSpv = () => selectNode("local_spv");

  const selectExplorer = () => save(fromConnectionMode("explorer"));

  const selectRemote = async () => {
    // The Continue button is disabled until a probe succeeds; this guard only
    // covers a programmatic click.
    if (!probe.ok) return;
    await save({
      ...fromConnectionMode("remote_node"),
      node_rpc_url: remoteUrl.trim(),
      node_rpc_api_key: remoteApiKey,
      allow_remote_broadcast: boolToSetting(allowRemoteBroadcast),
    });
  };

  // One look for every choice. Where a node cannot run here, the two choices
  // that need one go after the two that work (and after the remote form).
  const cardBase =
    "flex flex-col items-start justify-start border-2 rounded-lg p-4 text-left transition hover:border-blue-500 hover:bg-blue-50 disabled:opacity-50 disabled:cursor-not-allowed disabled:hover:border-gray-300 disabled:hover:bg-transparent";
  const card = cn(cardBase, "border-gray-300");
  const ownNodeCard = cn(card, ownNodeUnsupported && "order-last");

  return (
    <div className="flex h-screen items-center justify-center bg-gray-100 p-6">
      <div className="bg-white rounded-lg shadow-lg max-w-2xl w-full max-h-full overflow-y-auto p-8">
        <h1 className="text-2xl font-bold text-gray-900 mb-2">How do you want to connect?</h1>
        <p className="text-gray-500 mb-4">
          Your keys and recovery phrase stay on this device whichever you pick. This decides how the
          wallet reads the chain and sends; you can change it later in Settings.
        </p>

        {/* G1: network picked here gates the remote-node probe and seeds the
            wallet-creation step. Changing it invalidates any prior probe so a
            "connected" result can't survive onto a different chain. */}
        <div className="flex flex-col gap-1 mb-4">
          <label className="text-sm font-medium text-gray-700">Network</label>
          <NetworkSelect
            value={network}
            onChange={(n) => {
              // Changing the network invalidates any prior probe, so a
              // "connected" result cannot survive onto a different chain.
              probe.reset();
              onNetworkChange(n);
            }}
            testId="onboarding-network-select"
            className="max-w-xs"
          />
        </div>

        {saveError && (
          <div
            className="text-sm text-red-600 mb-4"
            role="alert"
            data-testid="connection-save-error"
          >
            {saveError}
          </div>
        )}

        {ownNodeUnsupported && (
          <div
            className="text-sm text-amber-900 bg-amber-50 border border-amber-200 rounded p-3 mb-4"
            data-testid="own-node-unsupported"
          >
            Namehold cannot start a node of its own on this system yet. To send from here, connect
            to an hsd full node you run yourself, on this computer or somewhere else. Without a node
            the wallet shows your balances and names and cannot send.
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          {/* SPV */}
          <button
            onClick={selectSpv}
            disabled={ownNodeUnsupported || downloading}
            className={ownNodeCard}
            data-testid="select-spv-button"
          >
            <h3 className="font-bold text-gray-900">
              Light mode{" "}
              {!ownNodeUnsupported && (!hsdMissing || offer) && (
                <span className="font-normal text-blue-600">(recommended, quick start)</span>
              )}
            </h3>
            {ownNodeUnsupported ? (
              unavailable
            ) : (
              <p className="text-xs text-gray-600 mt-2">
                A small SPV node on this device: about 150 MB and an hour or two to sync, then sends
                like a full node. Name details trail the chain by a few hours, the node&apos;s peers
                can tell which addresses are yours, and Shakedex and Speed up are off. Switch to a
                full node any time in Settings › Connections.
              </p>
            )}
            {hsdNote}
          </button>

          {/* Local full node */}
          <button
            onClick={selectLocal}
            disabled={ownNodeUnsupported || downloading}
            className={ownNodeCard}
            data-testid="select-local-button"
          >
            <h3 className="font-bold text-gray-900">
              Local Full Node{" "}
              {!ownNodeUnsupported && (!hsdMissing || offer) && (
                <span className="font-normal text-gray-500">(best privacy)</span>
              )}
            </h3>
            {ownNodeUnsupported ? (
              unavailable
            ) : (
              <p className="text-xs text-gray-600 mt-2">
                Start hsd on this device. About 125 GB on disk and a day or more to sync; needs a
                steady connection. Everything works, and no peer learns your addresses.
              </p>
            )}
            {hsdNote}
          </button>

          {/* The download a node choice started, under the row of those
              choices: progress and Cancel, or why it failed and Try again. */}
          {offer && download.state.phase !== "idle" && download.state.phase !== "done" && (
            <div className="md:col-span-2 space-y-1" data-testid="onboarding-hsd-download">
              <div className="text-xs font-medium text-gray-700">
                hsd for {downloadFor === "local_spv" ? "Light mode" : "Local Full Node"}
              </div>
              <HsdDownloadStatus
                state={download.state}
                onCancel={() => void download.cancel()}
                onRetry={() => void selectNode(downloadFor ?? "local_full")}
              />
            </div>
          )}

          {/* Remote node: opens the form below, saves nothing by itself. */}
          <button
            onClick={() => setRemoteOpen((open) => !open)}
            aria-expanded={remoteOpen}
            className={cn(cardBase, remoteOpen ? "border-blue-500 bg-blue-50" : "border-gray-300")}
            data-testid="choose-remote-button"
          >
            <h3 className="font-bold text-gray-900">Remote Node</h3>
            <p className="text-xs text-gray-600 mt-2">
              Point to an hsd full node that is already running, here or elsewhere. Fast setup. The
              node learns which addresses are yours; your keys stay here.
            </p>
          </button>

          {/* No node at all: what works on any system, straight away. */}
          <button onClick={selectExplorer} className={card} data-testid="select-explorer-button">
            <h3 className="font-bold text-gray-900">
              Without a node <span className="font-normal text-gray-500">(read-only)</span>
            </h3>
            <p className="text-xs text-gray-600 mt-2" data-testid="explorer-note">
              Balances and names are read from a public explorer, and the wallet cannot send. You
              can connect a node later in Settings.
            </p>
          </button>

          {offer && (
            <p className="md:col-span-2 text-xs text-gray-600" data-testid="own-hsd-line">
              Installing hsd yourself (<code>npm i -g hsd</code>)? Continue with{" "}
              <button
                type="button"
                className="text-blue-600 underline disabled:opacity-50"
                onClick={() => void save(fromConnectionMode("local_full"))}
                disabled={downloading}
                data-testid="own-hsd-local-button"
              >
                Local Full Node
              </button>{" "}
              or{" "}
              <button
                type="button"
                className="text-blue-600 underline disabled:opacity-50"
                onClick={() => void save(fromConnectionMode("local_spv"))}
                disabled={downloading}
                data-testid="own-hsd-spv-button"
              >
                Light mode
              </button>{" "}
              without the download. Until hsd is there, the wallet only reads, from the explorer,
              and cannot send.
            </p>
          )}

          {/* Under the row of the card that opens it, above any card turned off. */}
          {remoteOpen && (
            <div
              className="md:col-span-2 border-2 border-blue-500 rounded-lg p-4"
              data-testid="remote-node-form"
            >
              <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
                <RemoteNodeFields
                  url={remoteUrl}
                  apiKey={remoteApiKey}
                  onUrlChange={setRemoteUrl}
                  onApiKeyChange={setRemoteApiKey}
                  probe={probe}
                  expectedNetwork={network}
                  urlPlaceholder="https://node.example.com:12037"
                  apiKeyPlaceholder="API key (optional)"
                  urlTestId="remote-url-input"
                  apiKeyTestId="remote-api-key-input"
                  actionsClassName="md:col-span-2"
                />
              </div>
              <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
                <AllowRemoteBroadcastToggle
                  checked={allowRemoteBroadcast}
                  onChange={setAllowRemoteBroadcast}
                  size="xs"
                />
                <Button
                  size="sm"
                  onClick={selectRemote}
                  disabled={!probe.ok}
                  data-testid="select-remote-button"
                >
                  Continue
                </Button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
