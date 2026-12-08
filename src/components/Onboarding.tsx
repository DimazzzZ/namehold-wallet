import { useQueryClient } from "@tanstack/react-query";
import { useSettingsStore } from "../stores/settings";
import { AddWalletForm } from "./AddWalletForm";
import { useState } from "react";
import { Button } from "./ui/Button";
import { useNodeConnectionCheck } from "../hooks/useNodeConnectionCheck";
import { useNodeStatus } from "../queries/node";
import { fromConnectionMode } from "../lib/connectionMode";
import { boolToSetting } from "../lib/settingsBool";
import { AllowRemoteBroadcastToggle } from "./ui/AllowRemoteBroadcastToggle";
import { NetworkSelect } from "./ui/NetworkSelect";
import { RemoteNodeFields } from "./ui/RemoteNodeFields";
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
 * Three options: Local full node (default), Remote node, or light mode (SPV),
 * and below them a way on without any node (read-only).
 * Persists chain_source and node_mode (and the node URL, API key and
 * remote-send choice for a remote node), then advances to wallet creation.
 *
 * A local full node and light mode both run hsd on this computer, which the
 * user installs. The screen says so when hsd is not found, and where Namehold
 * cannot run a node at all (Windows, for now) it turns both choices off
 * rather than let the user pick one that cannot work.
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
  const [remoteUrl, setRemoteUrl] = useState("");
  const [remoteApiKey, setRemoteApiKey] = useState("");
  const [allowRemoteBroadcast, setAllowRemoteBroadcast] = useState(false);
  const probe = useNodeConnectionCheck();
  const [saveError, setSaveError] = useState<string | null>(null);
  // Known only once the backend answers: until then nothing is claimed.
  const { data: node } = useNodeStatus();
  const ownNodeUnsupported = node?.own_node_supported === false;
  const hsdMissing = !ownNodeUnsupported && node?.binary_found === false;
  const hsdNote = hsdMissing ? (
    <p className="text-xs text-amber-800 mt-2">
      hsd is not installed on this computer. This choice runs hsd, which you install yourself (
      <code>npm i -g hsd</code>). Until it is there, the wallet only reads, from the explorer, and
      cannot send.
    </p>
  ) : null;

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

  const selectLocal = () => save(fromConnectionMode("local_full"));

  const selectSpv = () => save(fromConnectionMode("local_spv"));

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

  return (
    <div className="flex h-screen items-center justify-center bg-gray-100 p-6">
      <div className="bg-white rounded-lg shadow-lg max-w-2xl w-full p-8">
        <h1 className="text-2xl font-bold text-gray-900 mb-2">How do you want to connect?</h1>
        <p className="text-gray-500 mb-6">
          Your keys stay on this device. Choose how the wallet reads and sends transactions. Remote
          and light mode are a privacy/trust tradeoff, not custody — your recovery phrase never
          leaves this device.
        </p>

        {/* G1: network picked here gates the remote-node probe and seeds the
            wallet-creation step. Changing it invalidates any prior probe so a
            "connected" result can't survive onto a different chain. */}
        <div className="flex flex-col gap-1 mb-6">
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
            Namehold cannot run a node on this system yet, so a local full node and light mode are
            not available here. Connect to a node that runs somewhere else, or continue without a
            node.
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
          {/* Local full node */}
          <button
            onClick={selectLocal}
            disabled={ownNodeUnsupported}
            className="flex flex-col items-start justify-start border-2 border-gray-300 rounded-lg p-4 text-left hover:border-blue-500 hover:bg-blue-50 transition disabled:opacity-50 disabled:cursor-not-allowed disabled:hover:border-gray-300 disabled:hover:bg-transparent"
            data-testid="select-local-button"
          >
            <h3 className="font-bold text-gray-900">
              Local Full Node{" "}
              {!ownNodeUnsupported && !hsdMissing && (
                <span className="font-normal text-gray-500">(default)</span>
              )}
            </h3>
            <p className="text-xs text-gray-600 mt-2">
              Start hsd on this device. About 125 GB on disk and a day or more to sync; needs a
              steady connection. Best privacy.
            </p>
            {hsdNote}
          </button>

          {/* Remote node */}
          <div className="border-2 border-gray-300 rounded-lg p-4 hover:border-blue-500 transition">
            <h3 className="font-bold text-gray-900">Remote Node</h3>
            <p className="text-xs text-gray-600 mt-2">
              Point to a remote hsd RPC. Fast setup, no local chain. Keys stay local.
            </p>
            <div className="mt-3 space-y-2">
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
                actionsLayout="stack"
              />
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

          {/* SPV */}
          <button
            onClick={selectSpv}
            disabled={ownNodeUnsupported}
            className="flex flex-col items-start justify-start border-2 border-gray-300 rounded-lg p-4 text-left hover:border-blue-500 hover:bg-blue-50 transition disabled:opacity-50 disabled:cursor-not-allowed disabled:hover:border-gray-300 disabled:hover:bg-transparent"
            data-testid="select-spv-button"
          >
            <h3 className="font-bold text-gray-900">
              Light mode{" "}
              {!ownNodeUnsupported && !hsdMissing && (
                <span className="font-normal text-blue-600">(new, quick start)</span>
              )}
            </h3>
            <p className="text-xs text-gray-600 mt-2">
              A small SPV node on this device: about 150 MB and an hour or two to sync, then sends
              like a full node. Name details trail the chain by a few hours, and the node&apos;s
              peers can tell which addresses are yours.
            </p>
            {hsdNote}
          </button>
        </div>

        {/* No node at all: what works on any system, straight away. */}
        <div className="mt-4 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-gray-600">
          <Button size="sm" onClick={selectExplorer} data-testid="select-explorer-button">
            Continue without a node
          </Button>
          <span data-testid="explorer-note">
            Read-only: balances and names are read from a public explorer, and the wallet cannot
            send. You can connect a node later in Settings.
          </span>
        </div>
      </div>
    </div>
  );
}
