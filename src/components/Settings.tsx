import { useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Download, FolderOpen, TriangleAlert } from "lucide-react";
import { Icon } from "./ui/Icon";
import { PageHeader } from "./ui/PageHeader";
import { SettingsSectionNav } from "./settings/SettingsSectionNav";
import { HsdSourceChoice, NoHsdForLocalNode, hsdInUseText } from "./settings/HsdSourceChoice";
import { NamebaseDashboard } from "./NamebaseDashboard";
import { parseSettingsSection, type SettingsSection } from "../lib/settingsSections";
import { useState, useEffect } from "react";
import { useSettingsStore } from "../stores/settings";
import { useNodeStatus, useStartHsd, useStopHsd, useResyncHsd } from "../queries/node";
import { useActiveProfile, useSaveBidBackup } from "../queries/wallet";
import { open, save } from "../lib/dialog";
import { isTauri } from "../lib/runtime";
import { defaultNodeRpcUrl } from "../lib/utils";
import { RATE_WINDOW_MS, syncEtaText, type SyncSample } from "../lib/syncEta";
import { invoke } from "../lib/invoke";
import { requestNotificationPermission } from "../lib/notifications";
import { Input } from "./ui/Input";
import { Button } from "./ui/Button";
import { NotificationToggle } from "./ui/NotificationToggle";
import { StickyFooter } from "./ui/StickyFooter";
import { AllowRemoteBroadcastToggle } from "./ui/AllowRemoteBroadcastToggle";
import { RemoteNodeFields } from "./ui/RemoteNodeFields";
import { useNodeConnectionCheck } from "../hooks/useNodeConnectionCheck";
import type { ChainSource, NodeMode } from "../types";
import {
  CONNECTION_MODE_LABELS,
  fromConnectionMode,
  toConnectionMode,
  type ConnectionMode,
} from "../lib/connectionMode";
import { boolToSetting, hasStoredSecret, settingToBool } from "../lib/settingsBool";
import { isProtectedSettingKey, sessionTimeoutError } from "../lib/protectedSettings";
import { LIGHT_MODE_SWITCH, LIGHT_MODE_SWITCH_HELP } from "../lib/exchangeText";
import { useUiStore } from "../stores/ui";
import { Tooltip } from "./ui/Tooltip";
import {
  networkDisplayName,
  networkExplorerSettingKey,
  networkNodeSettingKey,
  nodeActionLabel,
  nodeBusyLabel,
  nodeNotAnsweringLabel,
  OUTSIDE_NODE_NOT_STOPPED,
  confirmResync,
} from "../lib/nodeNetwork";
import { UpdatesSettings } from "./UpdatesSettings";
import { useAppUpdate } from "../hooks/useAppUpdate";
import { FEE_RATE_RULE, MIN_FEE_RATE_DOOS_PER_KVB, parseDoosPerKvb } from "../lib/feeRate";
import {
  MAX_ADDRESS_GAP_LIMIT,
  MAX_SIGNER_SESSION_SECS,
  MIN_SIGNER_SESSION_SECS,
} from "../lib/settingsDefaults";
import {
  enable as enableAutostart,
  disable as disableAutostart,
  isEnabled as isAutostartEnabled,
} from "@tauri-apps/plugin-autostart";
import { EXCHANGE_QUERY_ROOT } from "../queries/exchange";

/**
 * Validate the explorer base URL field (Task 11 / S1). Empty is allowed —
 * it falls back to the backend's own default (`DEFAULT_EXPLORER_URL`) — but
 * anything non-empty must carry an `http(s)://` scheme, since the backend
 * builds requests as `${url}/api/...` and a bare host/path would silently
 * fail every explorer call. Returns an error message, or `null` when valid.
 */
/**
 * The explorer field's placeholder: what the app reads from when the field is
 * empty. HNSFans serves mainnet only; on any other network the app uses no
 * explorer unless one is set (`Network::default_explorer_base_url`).
 */
export function explorerPlaceholder(network: string | null): string {
  return network == null || network === "mainnet"
    ? "https://api.hnsfans.com"
    : `None on ${network}: set one to read from an explorer`;
}

export function validateExplorerUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed === "") return null;
  if (!/^https?:\/\/[^\s]+$/i.test(trimmed)) {
    return "Explorer URL must start with http:// or https://";
  }
  return null;
}

/**
 * One coherent settings model for the non-custodial wallet, in six sections
 * (`?section=`, lib/settingsSections.ts) over one form and one save bar:
 *   - Connections: the explorer URL (node-free reads) and the hsd node RPC
 *     (needed only to send).
 *   - Node & tray, Notifications, Backup & import (incl. the Namebase
 *     history import), Updates.
 *   - Advanced: address gap limit, signer session timeout, fee rate, Shakedex.
 * No legacy hsd-wallet / connection-mode / write-mode config.
 */
export function Settings() {
  const { settings, loaded, saveAll, update } = useSettingsStore();
  const queryClient = useQueryClient();
  const showToast = useUiStore((s) => s.showToast);
  const { data: profile } = useActiveProfile();
  const saveBidBackup = useSaveBidBackup();

  const [form, setForm] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState(false);
  const [dirty, setDirty] = useState(false);
  // The open section lives in the URL; every section renders inside this one
  // mounted form, so unsaved edits and the node probe survive switching.
  const [params, setParams] = useSearchParams();
  const section = parseSettingsSection(params.get("section"));
  const goSection = (key: SettingsSection) => setParams({ section: key }, { replace: true });
  const nodeProbe = useNodeConnectionCheck();

  // The persisted pair the Chain source selector reads and writes, resolved
  // once so the selector and the remote-broadcast toggle below agree on the
  // mode without re-casting the untyped form at every use.
  const chainSource = (form.chain_source ?? "local_node") as ChainSource;
  const nodeMode = (form.node_mode ?? "full") as NodeMode;

  // Full or SPV and autostart are the active wallet's network's (spec
  // 2026-10-24 R10): the form shows that network's keys, falling back to the
  // app-wide ones, and Save writes them back to the network's keys.
  const profileNetwork = profile?.network ?? null;
  const ofNetwork = (base: "node_mode" | "autostart_hsd"): string | undefined => {
    const all = (settings ?? {}) as unknown as Record<string, string | undefined>;
    return (
      (profileNetwork ? all[networkNodeSettingKey(base, profileNetwork)] : undefined) ?? all[base]
    );
  };
  // The explorer and its fallback are the active wallet's network's too
  // (spec 2026-12-10 R2), with no app-wide value behind them.
  const ofExplorer = (base: "explorer_api_url" | "explorer_fallback_url"): string => {
    const all = (settings ?? {}) as unknown as Record<string, string | undefined>;
    return all[networkExplorerSettingKey(base, profileNetwork)] ?? "";
  };
  const explorerNetwork = profileNetwork ?? "mainnet";
  // The value the form shows for `key` before any edit: the stored setting,
  // or for the node mode and autostart the active network's own.
  const shownSetting = (key: string): string => {
    const all = (settings ?? {}) as unknown as Record<string, string | undefined>;
    if (key === "node_mode" || key === "autostart_hsd") return ofNetwork(key) ?? all[key] ?? "";
    if (key === "explorer_api_url" || key === "explorer_fallback_url") return ofExplorer(key);
    return all[key] ?? "";
  };
  useEffect(() => {
    if (settings) {
      setForm({
        node_rpc_url: settings.node_rpc_url,
        node_rpc_api_key: settings.node_rpc_api_key,
        hsd_prefix: settings.hsd_prefix,
        hsd_path: settings.hsd_path,
        autostart_hsd: ofNetwork("autostart_hsd") ?? settings.autostart_hsd,
        background_sync_enabled: settings.background_sync_enabled,
        node_mode: (ofNetwork("node_mode") ?? settings.node_mode) as NodeMode,
        explorer_api_url: ofExplorer("explorer_api_url"),
        explorer_fallback_url: ofExplorer("explorer_fallback_url"),
        chain_source: settings.chain_source,
        allow_remote_broadcast: settings.allow_remote_broadcast,
        address_gap_limit: settings.address_gap_limit,
        signer_session_timeout_seconds: settings.signer_session_timeout_seconds,
        deadline_notify_enabled: settings.deadline_notify_enabled,
        deadline_notify_reveal_lead_blocks: settings.deadline_notify_reveal_lead_blocks,
        deadline_notify_renewal_lead_days: settings.deadline_notify_renewal_lead_days,
        watchlist_notify_enabled: settings.watchlist_notify_enabled,
        watchlist_notify_bidding_soon_lead_blocks:
          settings.watchlist_notify_bidding_soon_lead_blocks,
        watchlist_notify_highest_bid_threshold_hns:
          settings.watchlist_notify_highest_bid_threshold_hns,
        close_to_tray: settings.close_to_tray,
        launch_at_login: settings.launch_at_login,
        fee_rate_doos_per_kvb: settings.fee_rate_doos_per_kvb,
        shakedex_experimental: settings.shakedex_experimental,
        exchange_light_mode: settings.exchange_light_mode,
      });
    }
  }, [settings]);
  // The wallet's network can arrive after the settings: then only the
  // network fields follow it, so nothing the user already edited is reset.
  useEffect(() => {
    if (settings && profileNetwork) {
      setForm((f) => {
        const next = { ...f };
        for (const base of ["node_mode", "autostart_hsd"] as const) {
          const value = ofNetwork(base);
          if (value !== undefined) next[base] = value;
        }
        for (const base of ["explorer_api_url", "explorer_fallback_url"] as const) {
          next[base] = ofExplorer(base);
        }
        return next;
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [profileNetwork]);

  // On mount, check the OS autostart state and reconcile with our DB.
  // If they differ, the OS state is authoritative (the user may have toggled
  // it via System Preferences), so update our DB to match. That is not an edit
  // of the user's, so it leaves the save bar alone.
  useEffect(() => {
    if (!isTauri() || !loaded) return; // Skip on web; the DB value isn't known yet.
    const syncAutostart = async () => {
      try {
        const value = (await isAutostartEnabled()) ? "1" : "0";
        if (value !== useSettingsStore.getState().settings?.launch_at_login) {
          await update("launch_at_login", value);
        }
      } catch (err) {
        // Autostart plugin may not be available on all platforms or in dev.
        // Silent no-op — the checkbox reflects the DB value, which is safe.
      }
    };
    syncAutostart();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded]); // Once, as soon as the settings are in.

  if (!loaded || !settings) {
    return <div className="text-gray-500">Loading settings...</div>;
  }

  const updateField = (key: string, value: string) => {
    setForm((prev) => ({ ...prev, [key]: value }));
    setDirty(true);
  };
  // For a toggle that applies itself: there is nothing left for Save to do.
  const showApplied = (key: string, value: string) => {
    setForm((prev) => ({ ...prev, [key]: value }));
  };

  // Explorer base URL is used as `${url}/api/...` by the backend
  // (HnsFansClient / explorer_client_from_settings — Task 11 / S1), so it
  // must carry a scheme; empty is allowed (falls back to the backend
  // default). Returns null when valid.
  const explorerUrlError = validateExplorerUrl(form.explorer_api_url ?? "");
  // Fee rate is optional (empty = use backend default). Non-empty must parse
  // to a positive integer; parseDoosPerKvb floors to the minimum, so the only
  // failure mode we surface is "you typed something that isn't a whole number".
  const feeRateRaw = (form.fee_rate_doos_per_kvb ?? "").trim();
  const feeRateError = feeRateRaw && parseDoosPerKvb(feeRateRaw) === null ? FEE_RATE_RULE : null;

  // The gap limit is optional (empty = the default, 20). The backend uses a
  // whole number in 1..=MAX_ADDRESS_GAP_LIMIT and clamps a larger one, so
  // the field refuses anything else rather than save a value not used as typed.
  const gapRaw = (form.address_gap_limit ?? "").trim();
  const gapLimitError =
    gapRaw &&
    !(/^\d+$/.test(gapRaw) && Number(gapRaw) >= 1 && Number(gapRaw) <= MAX_ADDRESS_GAP_LIMIT)
      ? `Address gap limit must be a whole number from 1 to ${MAX_ADDRESS_GAP_LIMIT}`
      : null;

  // The rule the backend applies when it saves the timeout.
  const sessionTimeoutRefusal = sessionTimeoutError(form.signer_session_timeout_seconds ?? "");

  // A stored value outside its range lands here as an error while Save stays
  // disabled; the Advanced nav item gets a red dot and the save bar says why
  // (with Show from another section), so the block is never silent.
  const advancedHasError = !!feeRateError || !!gapLimitError || !!sessionTimeoutRefusal;

  // Pick the hsd data directory with the native folder browser (Finder).
  const pickDataDir = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: "Choose hsd data directory",
        defaultPath: form.hsd_prefix || undefined,
      });
      if (typeof selected === "string") {
        updateField("hsd_prefix", selected);
      }
    } catch (e) {
      showToast(`Couldn't open folder picker: ${e}`, "error");
    }
  };

  // A node the probe positively identified as being on another chain is not a
  // node this wallet can use: reads refuse it, sends refuse it, and saving it
  // just parks a broken setting. Only a POSITIVE mismatch blocks — a node that
  // was never tested, or one that didn't report its chain, saves as before.
  const nodeNetworkMismatch = nodeProbe.result?.networkMatches === false;

  // What blocks Save, and the section that holds it (same order as before).
  const saveBlock: { reason: string; section: SettingsSection } | null = explorerUrlError
    ? { reason: explorerUrlError, section: "connections" }
    : feeRateError
      ? { reason: feeRateError, section: "advanced" }
      : gapLimitError
        ? { reason: gapLimitError, section: "advanced" }
        : sessionTimeoutRefusal
          ? { reason: sessionTimeoutRefusal, section: "advanced" }
          : nodeNetworkMismatch
            ? {
                reason: `the node is on ${nodeProbe.result?.network ?? "another network"}, not this wallet's network`,
                section: "connections",
              }
            : null;
  const sectionErrors: Partial<Record<SettingsSection, boolean>> = {
    connections: !!explorerUrlError || nodeNetworkMismatch,
    advanced: advancedHasError,
  };

  const handleSave = async () => {
    if (explorerUrlError) {
      showToast(explorerUrlError, "error");
      return;
    }
    if (nodeNetworkMismatch) {
      showToast(
        `That node is on ${nodeProbe.result?.network ?? "another network"}, but this wallet is ${profile?.network ?? "on a different network"}. Point it at a matching node before saving.`,
        "error",
      );
      return;
    }
    // Normalize the trailing slash the same way the backend does
    // (`HnsFansClient::new` trims it) so the value shown here always matches
    // what's actually used — a stray slash would build `//api/...` URLs.
    const normalized: Record<string, string> = {
      ...form,
      explorer_api_url: (form.explorer_api_url ?? "").trim().replace(/\/+$/, ""),
    };
    const toSave: Record<string, string> = { ...normalized };
    // A protected setting (lib/protectedSettings.ts) the user left as the form
    // showed it is not sent: the secure window would only be asked to confirm
    // nothing. The form shows a network's own node mode, so that is what it
    // is compared with.
    for (const key of Object.keys(toSave)) {
      if (isProtectedSettingKey(key) && toSave[key] === shownSetting(key)) {
        delete toSave[key];
      }
    }
    for (const base of ["explorer_api_url", "explorer_fallback_url"] as const) {
      if (toSave[base] !== undefined) {
        toSave[networkExplorerSettingKey(base, profileNetwork)] = toSave[base];
        delete toSave[base];
      }
    }
    if (profileNetwork) {
      for (const base of ["node_mode", "autostart_hsd"] as const) {
        if (toSave[base] !== undefined) {
          toSave[networkNodeSettingKey(base, profileNetwork)] = toSave[base];
          delete toSave[base];
        }
      }
    }
    // Secret fields (currently `node_rpc_api_key`) are write-only: the backend
    // never returns their value, so the form always starts empty even when one
    // is stored. Saving that empty value would clobber the stored secret.
    // Skip the field on save when it's still empty AND the backend reported a
    // stored value via the `__has_<key>` marker.
    const hasStoredApiKey = hasStoredSecret(settings, "node_rpc_api_key");
    if (hasStoredApiKey && (toSave.node_rpc_api_key ?? "") === "") {
      delete toSave.node_rpc_api_key;
    }
    setSaving(true);
    try {
      // Declined in the secure window: nothing was saved, which is the
      // user's answer rather than a failure, so the form stays as edited.
      if (!(await saveAll(toSave))) return;
      setForm(normalized);
      setDirty(false);
      // The Exchange page's gate depends on the chain source and the sending
      // opt-in saved here: without this it kept the old state for a while
      // (QA 2026-11-11, Q10).
      void queryClient.invalidateQueries({ queryKey: [EXCHANGE_QUERY_ROOT] });
      showToast("Settings saved", "success");
    } catch (e) {
      showToast(`Failed to save: ${e}`, "error");
    } finally {
      setSaving(false);
    }
  };

  // Export every bid commitment (value, blind, nonce) for the active wallet
  // as a JSON backup file. This is the ONLY off-chain copy of a bid's true
  // value/nonce — losing it (without this backup) makes the lockup
  // unrecoverable unless the user still remembers their bid amount.
  const handleExportBidBackup = async () => {
    if (!profile) {
      showToast("No active wallet profile", "error");
      return;
    }
    try {
      const path = await save({
        filters: [{ name: "JSON", extensions: ["json"] }],
        defaultPath: `${profile.label || "wallet"}-bid-backup.json`,
      });
      if (!path) return;
      await saveBidBackup.mutateAsync({ walletProfileId: profile.id, path });
      showToast("Bid backup exported", "success");
    } catch (e) {
      showToast(`Bid backup export failed: ${e}`, "error");
    }
  };

  return (
    <div className="flex flex-col gap-5 min-h-full">
      <PageHeader
        title="Settings"
        subtitle="How this device connects, runs its node, notifies you and keeps backups."
      />
      <div className="flex gap-6 items-start">
        <SettingsSectionNav active={section} errors={sectionErrors} onSelect={goSection} />
        <div className="flex-1 min-w-0 max-w-xl flex flex-col gap-5">
          {section === "connections" && (
            <>
              {/* Connections: reads (explorer) + sending (node) in one place. */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-4">
                <h3 className="text-sm font-semibold text-gray-700">Connections</h3>

                <div className="space-y-2">
                  <Input
                    label={`Explorer base URL for ${explorerNetwork} (reads)`}
                    value={form.explorer_api_url ?? ""}
                    onChange={(e) => updateField("explorer_api_url", e.target.value)}
                    placeholder={explorerPlaceholder(profileNetwork)}
                    data-testid="explorer-url-input"
                  />
                  {explorerUrlError ? (
                    <div className="text-xs text-red-600" data-testid="explorer-url-error">
                      {explorerUrlError}
                    </div>
                  ) : (
                    <div className="text-xs text-gray-500">
                      Balance and names are read from this explorer when the node is not synced.
                      When the node is connected and fully synced, reads come from the local node
                      cache instead. Takes effect on the next Sync/read.
                    </div>
                  )}
                  <Input
                    label={`Explorer fallback URL for ${explorerNetwork} (optional)`}
                    value={form.explorer_fallback_url ?? ""}
                    onChange={(e) => updateField("explorer_fallback_url", e.target.value)}
                    placeholder="https://shakeshift.com"
                    data-testid="explorer-fallback-url-input"
                  />
                  <div className="text-xs text-gray-500">
                    Used when the primary explorer is unreachable. Leave empty to disable failover.
                  </div>
                </div>

                <div className="space-y-2 pt-2 border-t border-gray-100">
                  <label className="text-sm font-medium">Chain source</label>
                  <select
                    value={toConnectionMode(chainSource, nodeMode)}
                    onChange={(e) => {
                      const next = fromConnectionMode(e.target.value as ConnectionMode);
                      updateField("chain_source", next.chain_source);
                      updateField("node_mode", next.node_mode);
                    }}
                    className="w-full border border-gray-300 rounded px-2 py-1.5 text-sm"
                    data-testid="chain-source-select"
                  >
                    {(Object.keys(CONNECTION_MODE_LABELS) as ConnectionMode[]).map((mode) => (
                      <option key={mode} value={mode}>
                        {CONNECTION_MODE_LABELS[mode]}
                      </option>
                    ))}
                  </select>
                  <div className="text-xs text-gray-500">
                    Where the wallet sends transactions. Reads come from your node when it is
                    synced, otherwise the explorer. Remote and SPV are a privacy/trust tradeoff, not
                    custody — your keys never leave this device. Light mode runs a small SPV node
                    that reads your coins through its own wallet and sends; the first sync after
                    choosing it rereads the chain for about half an hour. Switching to or from light
                    mode needs an hsd restart (use "Re-sync node data" below if it misbehaves).
                  </div>
                  {chainSource === "local_node" && (
                    <NoHsdForLocalNode
                      onOwn={() => goSection("node")}
                      onRemote={() => {
                        const next = fromConnectionMode("remote_node");
                        updateField("chain_source", next.chain_source);
                        updateField("node_mode", next.node_mode);
                      }}
                    />
                  )}
                  <RemoteNodeFields
                    url={form.node_rpc_url ?? ""}
                    apiKey={form.node_rpc_api_key ?? ""}
                    onUrlChange={(v) => updateField("node_rpc_url", v)}
                    onApiKeyChange={(v) => updateField("node_rpc_api_key", v)}
                    probe={nodeProbe}
                    urlLabel="Node RPC URL (sending)"
                    urlPlaceholder={defaultNodeRpcUrl(profile?.network ?? "mainnet")}
                    apiKeyLabel="Node RPC API key"
                    apiKeyPlaceholder={
                      hasStoredSecret(settings, "node_rpc_api_key")
                        ? "•••••• (stored — leave blank to keep)"
                        : "(optional)"
                    }
                  />
                  <div className="text-xs text-gray-500">
                    Needed only to send or do name actions. Run hsd with{" "}
                    <code>--index-address</code>. See NODE_SETUP.md. "Test connection" reuses your
                    stored API key when the URL matches the saved node. Saving a change to the
                    explorers, the chain source or the node asks you to confirm it in the secure
                    window.
                  </div>
                  {chainSource === "remote_node" && (
                    <AllowRemoteBroadcastToggle
                      checked={settingToBool(form.allow_remote_broadcast)}
                      onChange={(v) => updateField("allow_remote_broadcast", boolToSetting(v))}
                      showDescription
                    />
                  )}
                </div>
              </div>
            </>
          )}
          {section === "node" && (
            <>
              {/* Node: where hsd lives, how it starts, and its live controls. */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-4">
                <h3 className="text-sm font-semibold text-gray-700">Node</h3>
                <div className="space-y-2">
                  <div className="flex items-end gap-2">
                    <div className="flex-1">
                      <Input
                        label="Node data directory (hsd --prefix)"
                        value={form.hsd_prefix ?? ""}
                        onChange={(e) => updateField("hsd_prefix", e.target.value)}
                        placeholder="(default: ~/.hsd)"
                      />
                    </div>
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={pickDataDir}
                      className="inline-flex items-center gap-1.5"
                    >
                      <Icon icon={FolderOpen} size={13} /> Browse…
                    </Button>
                  </div>
                  <div className="text-xs text-gray-500">
                    Where hsd stores the chain. Point this at e.g. <code>/Volumes/WD/hsd-data</code>{" "}
                    to keep the large chain off your home disk. Empty uses hsd's default (
                    <code>~/.hsd</code>).
                  </div>

                  <HsdSourceChoice
                    hsdPathConfigured={!!settings.hsd_path?.trim()}
                    pathField={
                      <>
                        <Input
                          label="hsd binary path (optional)"
                          value={form.hsd_path ?? ""}
                          onChange={(e) => updateField("hsd_path", e.target.value)}
                          placeholder="(auto-detect: Homebrew / npm / nvm / PATH)"
                        />
                        <div className="text-xs text-gray-500">
                          Leave empty to auto-detect. Set this if the app can't find your hsd
                          install (e.g. <code>$(which hsd)</code>): the full path of an executable
                          file. Saving a new program path or data directory asks you to confirm it
                          in the secure window; a program path is shown, and kept, as the file it
                          leads to.
                        </div>
                      </>
                    }
                  />

                  <label className="flex items-center gap-2 text-sm pt-2">
                    <input
                      type="checkbox"
                      checked={settingToBool(form.autostart_hsd)}
                      onChange={(e) =>
                        updateField("autostart_hsd", boolToSetting(e.target.checked))
                      }
                      data-testid="autostart-hsd-checkbox"
                    />
                    {profileNetwork
                      ? `Start the ${networkDisplayName(profileNetwork)} node automatically`
                      : "Autostart HSD when the app launches"}
                  </label>
                  <div className="text-xs text-gray-500">
                    Starts this network's hsd when one of its wallets becomes active, and at launch.
                    Each network has its own node and its own setting. If a node is already running,
                    Namehold adopts it instead of starting a duplicate.
                  </div>

                  <label className="flex items-center gap-2 text-sm pt-2">
                    <input
                      type="checkbox"
                      checked={form.background_sync_enabled === "1"}
                      onChange={async (e) => {
                        const enabled = e.target.checked;
                        // Update local form state immediately for responsive UI.
                        showApplied("background_sync_enabled", enabled ? "1" : "0");
                        try {
                          // The specialized command also spawns/stops the daemon,
                          // and persists the setting itself. Applied immediately (no
                          // Save button) so users see the daemon start/stop right away.
                          await invoke("set_background_sync_enabled", { enabled });
                          showToast(
                            enabled
                              ? "Background sync enabled — daemon started"
                              : "Background sync disabled — daemon stopped",
                            "success",
                          );
                        } catch (err) {
                          // Revert form state if the command failed.
                          showApplied("background_sync_enabled", enabled ? "0" : "1");
                          showToast(`Failed to toggle background sync: ${err}`, "error");
                        }
                      }}
                      data-testid="background-sync-checkbox"
                    />
                    Sync in background (keep wallet up to date when app is closed)
                  </label>
                  <div className="text-xs text-gray-500">
                    Runs a lightweight sync process every 60 seconds. When enabled, the local hsd
                    node keeps running after you close the app so the daemon can query it. The next
                    app launch adopts the running node — no duplicate is spawned.
                  </div>

                  <NodeControl dirty={dirty} hsdPathConfigured={!!settings.hsd_path?.trim()} />
                </div>
              </div>
              {/* System tray: close-to-tray + launch-at-login. Both toggles apply
          immediately (no Save button) because they have side effects the user
          should see right away. */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">System Tray</h3>

                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    checked={form.close_to_tray === "1"}
                    onChange={async (e) => {
                      const enabled = e.target.checked;
                      showApplied("close_to_tray", enabled ? "1" : "0");
                      try {
                        await invoke("set_close_to_tray_enabled", { enabled });
                      } catch (err) {
                        showApplied("close_to_tray", enabled ? "0" : "1");
                        showToast(`Failed to toggle close-to-tray: ${err}`, "error");
                      }
                    }}
                    data-testid="close-to-tray-checkbox"
                  />
                  Close to tray (keep running in background)
                </label>
                <div className="text-xs text-gray-500">
                  When enabled, closing the window hides Namehold to the menu bar instead of
                  quitting. The node and background sync keep running. Click the tray icon to
                  reopen, or use Quit from the tray menu.
                </div>

                <label className="flex items-center gap-2 text-sm pt-2">
                  <input
                    type="checkbox"
                    checked={form.launch_at_login === "1"}
                    disabled={import.meta.env.DEV}
                    onChange={async (e) => {
                      const enabled = e.target.checked;
                      showApplied("launch_at_login", enabled ? "1" : "0");
                      try {
                        if (enabled) {
                          await enableAutostart();
                        } else {
                          await disableAutostart();
                        }
                        // Persist in our settings DB so the checkbox reflects reality
                        // on next load (the OS mechanism is the source of truth for
                        // whether it actually launches, but we need a local record for
                        // the checkbox state).
                        await invoke("update_setting", {
                          key: "launch_at_login",
                          value: enabled ? "1" : "0",
                        });
                      } catch (err) {
                        showApplied("launch_at_login", enabled ? "0" : "1");
                        showToast(`Failed to toggle launch at login: ${err}`, "error");
                      }
                    }}
                    data-testid="launch-at-login-checkbox"
                  />
                  Launch at login
                </label>
                <div className="text-xs text-gray-500">
                  {import.meta.env.DEV ? (
                    <span className="text-amber-600">
                      Unavailable in dev builds — autostart would register the debug binary path,
                      breaking login-launch for the installed app.
                    </span>
                  ) : (
                    <>
                      Start Namehold automatically when you log in. Pairs well with &quot;Close to
                      tray&quot; for an always-available menu-bar experience.
                    </>
                  )}
                </div>
              </div>
            </>
          )}
          {section === "notifications" && (
            <>
              {/* notifications */}
              {/* Deadline notifications (I1): opt-in OS alerts before a reveal
          window or renewal deadline is missed. */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Notifications</h3>
                <div className="text-xs text-gray-500">
                  Get an OS notification before a bid&apos;s reveal window closes (miss it and the
                  lockup is forfeit) or a name&apos;s renewal is due. Checked on app start and every
                  ~10 minutes.
                </div>
                <NotificationSettings form={form} updateField={updateField} />
              </div>

              {/* Watchlist notifications: opt-in OS alerts about WATCHED (non-owned)
          names. Emitted by the background daemon (namehold-syncd), so they
          fire even when the app is closed (requires background sync on). */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Watchlist notifications</h3>
                <div className="text-xs text-gray-500">
                  Get an OS notification when a name on your watchlist enters bidding, becomes
                  available again, is about to open for bidding, or when its highest bid crosses a
                  threshold. Handled by the background sync daemon, so alerts fire even when the app
                  is closed.
                </div>
                <WatchlistNotificationSettings form={form} updateField={updateField} />
              </div>

              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Update notifications</h3>
                <div className="text-xs text-gray-500">
                  Get an OS notification when a new version of Namehold is available. Checked every
                  ~4 hours in the background, so you will be alerted even when the app is hidden in
                  the system tray.
                </div>
                <UpdateNotificationSettings form={form} updateField={updateField} />
              </div>

              {/* Debug notifications: dev-only. Fires the app's real OS notifications
          on demand so both dispatch backends (Tauri plugin for deadlines,
          notify-rust for watchlist) can be verified visually. Compiled out
          of production bundles via `import.meta.env.DEV`; the underlying
          `simulate_notification` command is also debug-gated on the Rust
          side (`#[cfg(debug_assertions)]`). */}
              {import.meta.env.DEV && isTauri() && (
                <div
                  className="bg-white rounded p-4 border border-gray-200 space-y-3"
                  data-testid="debug-notifications-panel"
                >
                  <h3 className="text-sm font-semibold text-gray-700">
                    Debug notifications (dev only)
                  </h3>
                  <div className="text-xs text-gray-500">
                    Fires each real OS notification with a sample payload. Uses the same code paths
                    the deadline scanner and watchlist daemon use, so what you see is what a real
                    user would see.
                  </div>
                  <DebugNotificationsPanel />
                </div>
              )}
            </>
          )}
          {section === "import" && (
            <>
              {/* Backup: bid commitments (value/blind/nonce) are the only off-chain
          copy — losing the DB row without a backup can make an in-flight
          lockup unrecoverable. */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Backup</h3>
                <div className="text-xs text-gray-500">
                  Your bid commitments (amount, blind, nonce) for open auctions live only in this
                  wallet&apos;s local database — the blockchain only ever sees the blind. Export a
                  backup and store it alongside your seed phrase, in case this device is lost.
                </div>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={handleExportBidBackup}
                  disabled={saveBidBackup.isPending || !profile}
                  data-testid="export-bid-backup"
                >
                  <span className="inline-flex items-center gap-1.5">
                    <Icon icon={Download} size={13} />
                    {saveBidBackup.isPending ? "Exporting…" : "Export bid backup"}
                  </span>
                </Button>
              </div>

              <div className="flex flex-col gap-1">
                <h3 className="text-base font-semibold text-gray-900">Import from Namebase</h3>
                <p className="text-[13px] text-gray-500">
                  Was &ldquo;Move from Namebase&rdquo; in the sidebar. Namebase has shut down, so
                  only importing an exported history is left.
                </p>
              </div>
              <NamebaseDashboard />
            </>
          )}
          {section === "updates" && (
            <>
              {/* Updates: shows the running version and drives the check-for-updates
          flow (shared state with the global update banner). */}
              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Updates</h3>
                <UpdatesSettings />
              </div>

              {/* Simulate updates: dev-only. Seeds the shared update store from the
          last GitHub release (or a synthetic version when offline) so the
          banner + Updates card show the "available" notice — WITHOUT
          auto-installing. Clicking "Install now" then runs a fake download,
          so the whole update UX can be verified without a real signed
          release. Compiled out of production bundles via
          `import.meta.env.DEV`; the backing `fetch_latest_release_meta`
          command is also debug-gated on the Rust side. */}
              {import.meta.env.DEV && isTauri() && (
                <div
                  className="bg-white rounded p-4 border border-gray-200 space-y-3"
                  data-testid="debug-simulate-update-panel"
                >
                  <h3 className="text-sm font-semibold text-gray-700">
                    Simulate updates (dev only)
                  </h3>
                  <div className="text-xs text-gray-500">
                    Shows the "update available" notice in the banner and Updates card using the
                    last GitHub release (or a synthetic version when offline). It does not install
                    automatically — click "Install now" to run a fake download. No real download
                    happens.
                  </div>
                  <SimulateUpdatePanel />
                </div>
              )}
            </>
          )}
          {section === "advanced" && (
            <>
              <div
                className="bg-white rounded p-4 border border-gray-200 space-y-3"
                data-testid="settings-advanced"
              >
                <h3 className="text-sm font-semibold text-gray-700">Advanced</h3>
                <div className="space-y-3">
                  <div>
                    <Input
                      label="Address gap limit"
                      value={form.address_gap_limit ?? ""}
                      onChange={(e) => updateField("address_gap_limit", e.target.value)}
                      placeholder="20"
                      inputMode="numeric"
                      data-testid="settings-gap-limit"
                    />
                    {gapLimitError ? (
                      <div className="text-xs text-red-600 mt-1">{gapLimitError}</div>
                    ) : (
                      <div className="text-xs text-gray-500 mt-1">
                        Unused addresses each sync looks ahead for, per branch: 1 to{" "}
                        {MAX_ADDRESS_GAP_LIMIT}.
                      </div>
                    )}
                  </div>
                  <div>
                    <Input
                      label="Signer session timeout (seconds)"
                      value={form.signer_session_timeout_seconds ?? ""}
                      onChange={(e) =>
                        updateField("signer_session_timeout_seconds", e.target.value)
                      }
                      placeholder="900"
                      inputMode="numeric"
                      data-testid="settings-session-timeout"
                    />
                    {sessionTimeoutRefusal ? (
                      <div
                        className="text-xs text-red-600 mt-1"
                        data-testid="settings-session-timeout-error"
                      >
                        {sessionTimeoutRefusal}
                      </div>
                    ) : (
                      <div className="text-xs text-gray-500 mt-1">
                        The signer locks this long after its last use, and at the latest{" "}
                        {MAX_SIGNER_SESSION_SECS / 60} minutes after you unlock it:{" "}
                        {MIN_SIGNER_SESSION_SECS} to {MAX_SIGNER_SESSION_SECS} seconds. Saving a
                        change asks you to confirm it in the secure window.
                      </div>
                    )}
                  </div>
                  <div>
                    <Input
                      label="Fee rate (doos/kvB)"
                      value={form.fee_rate_doos_per_kvb ?? ""}
                      onChange={(e) => updateField("fee_rate_doos_per_kvb", e.target.value)}
                      placeholder={`empty = default (${MIN_FEE_RATE_DOOS_PER_KVB.toLocaleString()} = 1 sat/byte)`}
                      inputMode="numeric"
                      data-testid="settings-fee-rate"
                    />
                    {feeRateError ? (
                      <div
                        className="text-xs text-red-600 mt-1"
                        data-testid="settings-fee-rate-error"
                      >
                        {feeRateError}
                      </div>
                    ) : (
                      <div className="text-xs text-gray-500 mt-1">
                        Applied when a transaction is built without an explicit Advanced &gt; Fee
                        rate override. hsd&rsquo;s <code>rate</code> convention: 1000 doos/kvB = 1
                        sat/byte.
                      </div>
                    )}
                  </div>
                </div>
              </div>

              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Exchange</h3>
                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    checked={settingToBool(form.exchange_light_mode)}
                    onChange={(e) =>
                      updateField("exchange_light_mode", boolToSetting(e.target.checked))
                    }
                    data-testid="exchange-light-mode-checkbox"
                  />
                  {LIGHT_MODE_SWITCH}
                </label>
                <p className="text-xs text-gray-500" data-testid="exchange-light-mode-help">
                  {LIGHT_MODE_SWITCH_HELP}
                </p>
              </div>

              <div className="bg-white rounded p-4 border border-gray-200 space-y-3">
                <h3 className="text-sm font-semibold text-gray-700">Shakedex</h3>
                <label className="flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    checked={settingToBool(form.shakedex_experimental)}
                    onChange={(e) =>
                      updateField("shakedex_experimental", boolToSetting(e.target.checked))
                    }
                    data-testid="shakedex-experimental-checkbox"
                  />
                  Allow buying and selling names on mainnet through Shakedex (experimental)
                </label>
                <p className="text-xs text-gray-500">
                  Testnet and regtest are always allowed. Finalizing a purchase, and Finalize &amp;
                  sign, Cancel and Lower price on a listing you already have, work whatever this
                  says.
                </p>
              </div>
            </>
          )}
        </div>
      </div>

      {dirty && (
        // Fills the page's padding, so the bar sits on the window's edge in every
        // section and at any scroll position.
        <StickyFooter className="-mx-6 -mb-6 !-bottom-6 mt-auto">
          {saveBlock ? (
            <div
              className="flex items-center gap-2 text-xs text-red-600 mr-3"
              data-testid="settings-save-blocked"
            >
              <Icon icon={TriangleAlert} size={14} />
              <span>Can&rsquo;t save: {saveBlock.reason}</span>
              {saveBlock.section !== section && (
                <button
                  type="button"
                  className="text-blue-600 underline cursor-pointer"
                  onClick={() => goSection(saveBlock.section)}
                  data-testid="settings-save-blocked-show"
                >
                  Show
                </button>
              )}
            </div>
          ) : null}
          <Button onClick={handleSave} disabled={saving || !!saveBlock} data-testid="settings-save">
            {saving ? "Saving…" : "Save settings"}
          </Button>
        </StickyFooter>
      )}
    </div>
  );
}
function UpdateNotificationSettings({
  form,
  updateField,
}: {
  form: Record<string, string>;
  updateField: (key: string, value: string) => void;
}) {
  return (
    <NotificationToggle
      settingKey="update_notify_enabled"
      label="Notify when a new version is available"
      testId="update-notify-toggle"
      deniedTestId="update-notification-permission-denied"
      deniedConsequence={
        <>otherwise you won&apos;t get an alert when a new version is available.</>
      }
      form={form}
      updateField={updateField}
    />
  );
}

/**
 * Dev-only debug panel: one button per real notification kind. Each button
 * requests OS permission (must happen from this user gesture) and then
 * calls the debug-gated Tauri command `simulate_notification`, which
 * dispatches through the exact real backend the corresponding scanner uses
 * (Tauri plugin for reveal/renewal, notify-rust for the four watchlist
 * kinds). Any delivery error returned by the OS is surfaced inline —
 * matching how the deadline scanner already reports `delivery_error`.
 */
type SimKind = "reveal" | "renewal" | "bidding" | "reopened" | "bidding_soon" | "highbid";

const SIM_KINDS: Array<{ kind: SimKind; label: string; family: "Deadline" | "Watchlist" }> = [
  { kind: "reveal", label: "Reveal window closing", family: "Deadline" },
  { kind: "renewal", label: "Renewal due soon", family: "Deadline" },
  { kind: "bidding", label: "Bidding open", family: "Watchlist" },
  { kind: "reopened", label: "Re-opened / available", family: "Watchlist" },
  { kind: "bidding_soon", label: "Bidding opens soon", family: "Watchlist" },
  { kind: "highbid", label: "Highest bid crossed", family: "Watchlist" },
];

function DebugNotificationsPanel() {
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState<SimKind | null>(null);
  const [updateBusy, setUpdateBusy] = useState(false);

  const fire = async (kind: SimKind) => {
    setBusy(kind);
    setStatus(null);
    try {
      // macOS requires the permission request to originate from a user
      // gesture; the button click qualifies.
      const perm = await requestNotificationPermission();
      if (perm === "denied") {
        setStatus(`Permission denied — enable OS notifications for this app.`);
        return;
      }
      const deliveryError = await invoke<string | null>("simulate_notification", { kind });
      if (deliveryError) {
        setStatus(`Delivery error: ${deliveryError}`);
      } else {
        setStatus(`Fired: ${kind}`);
      }
    } catch (e) {
      setStatus(`Error: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  const fireUpdate = async () => {
    setUpdateBusy(true);
    setStatus(null);
    try {
      const perm = await requestNotificationPermission();
      if (perm === "denied") {
        setStatus(`Permission denied — enable OS notifications for this app.`);
        return;
      }
      const deliveryError = await invoke<string | null>("simulate_update_notification", {
        version: "9.9.9-test",
      });
      if (deliveryError) {
        setStatus(`Delivery error: ${deliveryError}`);
      } else {
        setStatus(`Fired: update available`);
      }
    } catch (e) {
      setStatus(`Error: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setUpdateBusy(false);
    }
  };

  return (
    <div className="space-y-3">
      <div className="grid grid-cols-2 gap-2">
        {SIM_KINDS.map(({ kind, label, family }) => (
          <Button
            key={kind}
            variant="secondary"
            onClick={() => fire(kind)}
            disabled={busy !== null}
            data-testid={`sim-notify-${kind}`}
          >
            <span className="text-xs">
              <span className="text-gray-400">[{family}]</span> {label}
            </span>
          </Button>
        ))}
        <Button
          variant="secondary"
          onClick={() => fireUpdate()}
          disabled={busy !== null || updateBusy}
          data-testid="sim-notify-update"
        >
          <span className="text-xs">
            <span className="text-gray-400">[Update]</span> New version available
          </span>
        </Button>
      </div>
      {status && (
        <div
          className="text-xs text-gray-600 bg-gray-50 border border-gray-200 rounded p-2"
          data-testid="debug-notify-status"
        >
          {status}
        </div>
      )}
    </div>
  );
}

/**
 * Dev-only "simulate an update" panel. One button seeds the shared
 * `useAppUpdate` store with the last GitHub release (or a synthetic bumped
 * version when offline) so both the banner and the Updates card show the
 * "available" notice. It does NOT auto-install — clicking "Install now" runs
 * a fake download loop (see `install()` + the `simulated` flag). No real
 * download happens — the real updater requires a signed artifact that dev
 * builds don't produce.
 *
 * The panel is rendered behind `import.meta.env.DEV && isTauri()` in the
 * Settings tree, so this component is tree-shaken from production bundles.
 */
function SimulateUpdatePanel() {
  const { phase, progress, available, simulateUpdateFlow, reset } = useAppUpdate();

  const pct = progress != null ? Math.round(progress * 100) : null;
  // While a simulated install runs (triggered by clicking "Install now"),
  // disable the seed button so a second click can't restart the flow mid-run.
  const busy = phase === "installing";

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <Button
          size="sm"
          variant="secondary"
          onClick={() => simulateUpdateFlow()}
          disabled={busy}
          data-testid="sim-update-available"
        >
          {busy ? "Simulating…" : "Simulate update available"}
        </Button>
        <Button
          size="sm"
          variant="secondary"
          onClick={() => reset()}
          disabled={phase === "idle"}
          data-testid="sim-update-reset"
        >
          Reset
        </Button>
      </div>
      <div
        className="text-xs text-gray-600 bg-gray-50 border border-gray-200 rounded p-2"
        data-testid="sim-update-status"
      >
        Phase: <span className="font-mono">{phase}</span>
        {available && (
          <>
            {" · v"}
            <span className="font-mono">{available.version}</span>
          </>
        )}
        {pct != null && phase === "installing" && <> · {pct}%</>}
      </div>
    </div>
  );
}

/**
 * Start/stop the app-managed hsd node and show its live status. hsd is launched
 * with the configured data directory; `dirty` warns that an unsaved directory
 * change won't apply until settings are saved.
 */
function NodeControl({ dirty, hsdPathConfigured }: { dirty: boolean; hsdPathConfigured: boolean }) {
  const { data: status, dataUpdatedAt } = useNodeStatus();
  const start = useStartHsd();
  const stop = useStopHsd();
  const resync = useResyncHsd();
  const showToast = useUiStore((s) => s.showToast);

  const connected = status?.connected ?? false;
  const processAlive = status?.process_alive ?? false;
  const network = status?.network ?? null;
  const outside = status?.ownership === "outside";
  const own = status?.ownership === "own";
  // Where Namehold cannot start a node at all (Windows, for now), neither
  // Start nor "install hsd" is the way on: a node the user runs is.
  const ownNodeUnsupported = status?.own_node_supported === false;
  const height = status?.height ?? null;
  const headers = status?.headers ?? null;
  const progress = status?.verification_progress ?? null;
  // The backend's own verdict, not a second copy of the rule. This used to be
  // re-derived here from height/headers/progress with a comment asking whoever
  // changed one to remember the other — which is the drift, written down.
  const synced = status?.synced ?? false;
  // The progress on every poll, for the time-left estimate; another network's
  // progress is another chain's, so a switch starts over.
  const [samples, setSamples] = useState<SyncSample[]>([]);
  useEffect(() => setSamples([]), [network]);
  useEffect(() => {
    if (progress == null) return;
    const now = Date.now();
    setSamples((prev) => [
      ...prev.filter((s) => now - s.at <= RATE_WINDOW_MS),
      { progress, at: now },
    ]);
  }, [progress, dataUpdatedAt]);
  const eta = connected && !synced ? syncEtaText(samples) : null;
  const etaSuffix = eta ? ` · ${eta}` : "";
  const pct =
    progress != null
      ? Math.floor(progress * 1000) / 10
      : headers != null && headers > 0 && height != null
        ? Math.min(100, Math.floor((height / headers) * 1000) / 10)
        : 100; // 1 decimal
  // Connected (RPC answers) → green; spawned but RPC not up yet → amber; else grey.
  // An own node that runs but has not answered long after its start → red.
  const stuck = !connected && status?.not_answering === true;
  const dotClass = connected
    ? "bg-green-500"
    : stuck
      ? "bg-red-500"
      : processAlive || status?.busy
        ? "bg-amber-500"
        : "bg-gray-300";
  const label = connected
    ? synced
      ? `Connected · block ${status?.height ?? "?"}${processAlive ? "" : " (external node)"}`
      : `Syncing · ${pct}%${etaSuffix}`
    : stuck
      ? nodeNotAnsweringLabel(network)
      : status?.busy
        ? nodeBusyLabel(network)
        : (status?.starting ?? processAlive)
          ? nodeActionLabel("Starting", network)
          : "Stopped";

  const onStart = async () => {
    try {
      const res = await start.mutateAsync();
      if (res?.connected) {
        showToast("hsd connected", "success");
      } else {
        showToast("hsd is starting… status will update when its RPC responds.", "info");
      }
    } catch (e) {
      showToast(`Failed to start hsd: ${e}`, "error");
    }
  };
  const onStop = async () => {
    try {
      await stop.mutateAsync();
      showToast("hsd stopped", "success");
    } catch (e) {
      showToast(`Failed to stop hsd: ${e}`, "error");
    }
  };
  const onResync = async () => {
    if (!confirmResync()) return;
    try {
      await resync.mutateAsync();
      showToast("Re-syncing: old chain backed up; hsd is downloading again.", "info");
    } catch (e) {
      showToast(`Failed to re-sync: ${e}`, "error");
    }
  };

  return (
    <div className="rounded border border-gray-200 bg-gray-50 p-3 space-y-2">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2 text-sm">
          <span className={`inline-block w-2 h-2 rounded-full ${dotClass}`} />
          <span className="font-medium">{label}</span>
        </div>
        {processAlive || connected || own ? (
          <Tooltip content={outside ? OUTSIDE_NODE_NOT_STOPPED : null}>
            <Button
              size="sm"
              variant="secondary"
              onClick={onStop}
              disabled={stop.isPending || outside}
              data-testid="node-stop-button"
            >
              {stop.isPending ? "Stopping…" : nodeActionLabel("Stop", network)}
            </Button>
          </Tooltip>
        ) : (
          <Button
            size="sm"
            onClick={onStart}
            disabled={
              start.isPending ||
              connected ||
              ownNodeUnsupported ||
              (!status?.binary_found && !hsdPathConfigured)
            }
          >
            {start.isPending ? "Starting…" : nodeActionLabel("Start", network)}
          </Button>
        )}
      </div>
      {connected && (
        <div className="space-y-1" data-testid="node-sync-progress">
          <div className="h-1.5 w-full rounded-full bg-gray-200 overflow-hidden">
            <div
              className={`h-full transition-all ${synced ? "bg-green-500" : "bg-blue-500"}`}
              style={{ width: `${synced ? 100 : pct}%` }}
            />
          </div>
          <div className="text-xs text-gray-500">
            {synced ? (
              <>
                Synced — 100% · block {status?.height ?? "?"}
                {headers ? ` / ${headers}` : ""}.
              </>
            ) : (
              <>
                Syncing the chain — {pct}% · block {status?.height ?? "?"}
                {headers != null && height != null && headers > height ? ` / ${headers}` : ""}
                {etaSuffix}. Spendable balance and sending become available once it finishes.
              </>
            )}
          </div>
        </div>
      )}
      <div className="text-xs text-gray-500 space-y-0.5">
        <div>
          Read source:{" "}
          <span className="font-medium">
            {status?.read_source === "local" ? "Local node cache" : "Explorer"}
          </span>
        </div>
        <div>
          Data dir: <code>{status?.data_dir ?? "…"}</code>
        </div>
        <div>
          {ownNodeUnsupported ? (
            <span className="text-amber-800" data-testid="node-own-unsupported">
              Namehold cannot start a node on this system yet. It uses an hsd you start yourself:
              set that node&apos;s API key under Connections.
            </span>
          ) : status?.binary_found ? (
            <span data-testid="node-hsd-in-use">
              {hsdInUseText(status) ?? `hsd ${status.version}`}
              {status.network ? ` · ${networkDisplayName(status.network)}` : ""}
            </span>
          ) : status?.bundle ? (
            <span className="text-red-600">
              No hsd yet — download Namehold&apos;s own above, or install it yourself.
            </span>
          ) : (
            <span className="text-red-600">
              hsd binary not found — install it (<code>npm i -g hsd</code>).
            </span>
          )}
        </div>
        {dirty && (
          <div className="text-amber-600">
            Save settings to apply a new data directory before starting.
          </div>
        )}
      </div>
      {/* Why the last start failed — shown when the RPC isn't answering, so a
          failed start never looks like a silent "Starting…". */}
      {!connected && status?.last_error && (
        <div className="space-y-2">
          <pre
            className="text-xs text-red-700 bg-red-50 border border-red-200 rounded p-2 whitespace-pre-wrap break-words"
            data-testid="node-last-error"
          >
            {status.last_error}
          </pre>
          {status.index_mismatch && (
            <Button
              size="sm"
              variant="primary"
              onClick={onResync}
              disabled={resync.isPending}
              data-testid="node-resync"
            >
              {resync.isPending ? "Re-syncing…" : "Re-sync node data"}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * Enable/disable toggle + lead-time inputs for the deadline notification
 * scanner (I1). The toggle drives an immediate OS permission request (must
 * happen from this user gesture — macOS silently denies requests made
 * without one) independent of the outer form's Save button; the enabled
 * flag and lead times themselves are plain form fields saved the same way
 * as every other setting.
 */
function NotificationSettings({
  form,
  updateField,
}: {
  form: Record<string, string>;
  updateField: (key: string, value: string) => void;
}) {
  return (
    <NotificationToggle
      settingKey="deadline_notify_enabled"
      label="Enable deadline notifications"
      testId="deadline-notify-toggle"
      deniedTestId="notification-permission-denied"
      deniedConsequence={
        <>
          deadlines will still show in-app, but you won&apos;t get an alert when the app isn&apos;t
          open.
        </>
      }
      form={form}
      updateField={updateField}
    >
      <div className="grid grid-cols-2 gap-3">
        <Input
          label="Reveal window lead time (blocks)"
          value={form.deadline_notify_reveal_lead_blocks ?? ""}
          onChange={(e) => updateField("deadline_notify_reveal_lead_blocks", e.target.value)}
          placeholder="144"
        />
        <Input
          label="Renewal lead time (days)"
          value={form.deadline_notify_renewal_lead_days ?? ""}
          onChange={(e) => updateField("deadline_notify_renewal_lead_days", e.target.value)}
          placeholder="30"
        />
      </div>
    </NotificationToggle>
  );
}

function WatchlistNotificationSettings({
  form,
  updateField,
}: {
  form: Record<string, string>;
  updateField: (key: string, value: string) => void;
}) {
  return (
    <NotificationToggle
      settingKey="watchlist_notify_enabled"
      label="Enable watchlist notifications"
      testId="watchlist-notify-toggle"
      deniedTestId="watchlist-notification-permission-denied"
      deniedConsequence={<>otherwise watchlist alerts won&apos;t reach you.</>}
      form={form}
      updateField={updateField}
    >
      <div className="grid grid-cols-2 gap-3">
        <Input
          label="Bidding-soon lead time (blocks)"
          type="number"
          value={form.watchlist_notify_bidding_soon_lead_blocks ?? ""}
          onChange={(e) => updateField("watchlist_notify_bidding_soon_lead_blocks", e.target.value)}
          placeholder="144"
          data-testid="watchlist-notify-bidding-lead-input"
        />
        <Input
          label="Highest-bid threshold (HNS)"
          type="number"
          step="0.01"
          value={form.watchlist_notify_highest_bid_threshold_hns ?? ""}
          onChange={(e) =>
            updateField("watchlist_notify_highest_bid_threshold_hns", e.target.value)
          }
          placeholder="e.g. 100"
          data-testid="watchlist-notify-highbid-input"
        />
      </div>
    </NotificationToggle>
  );
}
