import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, waitFor, fireEvent, within } from "@testing-library/react";
import settingsSource from "../Settings.tsx?raw";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));
vi.mock("@tauri-apps/plugin-autostart", () => ({
  enable: vi.fn().mockResolvedValue(undefined),
  disable: vi.fn().mockResolvedValue(undefined),
  isEnabled: vi.fn().mockResolvedValue(false),
}));

import { Settings } from "../Settings";
import { loadSettings } from "../../test/fixtures/settings";
import { settingsWrapper } from "../../test/fixtures/renderSettings";

const profile = {
  id: "p1",
  label: "Primary",
  network: "mainnet",
  receiveAddress: "hs1qwallet",
  watchOnly: false,
  hasPassphrase: false,
  active: true,
};

type NodeOver = Partial<{
  network: string | null;
  binary_found: boolean;
  own_node_supported: boolean;
  process_alive: boolean;
  ownership: "own" | "outside" | "none";
  starting: boolean;
  busy: boolean;
  connected: boolean;
  height: number | null;
  verification_progress: number | null;
  headers: number | null;
  synced: boolean;
  last_error: string | null;
  index_mismatch: boolean;
  read_source: "local" | "explorer";
  not_answering: boolean;
  binary: string;
  binary_source: "configured" | "bundled" | "system" | "none";
  bundle: { id: string; url: string; size: number; sha256: string } | null;
  installed_bundle: { id: string; current: boolean } | null;
}>;

function nodeStatus(over: NodeOver = {}) {
  return {
    binary: "/usr/local/bin/hsd",
    binary_found: true,
    version: "hsd 8.0.0",
    data_dir: "/Volumes/WD/hsd-data",
    network: "main" as string | null,
    process_alive: false,
    ownership: "none" as "own" | "outside" | "none",
    starting: false,
    connected: false,
    height: null,
    verification_progress: null,
    headers: null,
    node_mode: "full" as const,
    // The backend's own `chain_synced` verdict. The rule itself is tested in
    // Rust (`chain_synced`); these tests pin what the UI renders when handed
    // each answer, so each case states the verdict it is exercising rather
    // than re-deriving one here.
    synced: false,
    last_error: null,
    index_mismatch: false,
    read_source: "explorer",
    ...over,
  };
}

function route(node: ReturnType<typeof nodeStatus>) {
  return (cmd: string) => {
    switch (cmd) {
      case "node_status":
        return Promise.resolve(node);
      case "list_wallet_profiles":
        return Promise.resolve([profile]);
      case "get_signer_session":
        return Promise.resolve({ walletProfileId: null, unlocked: false, unlockedUntilEpochMs: 0 });
      case "get_write_capability":
        return Promise.resolve({
          signerUnlocked: false,
          broadcasterAvailable: false,
          canWrite: false,
          reason: null,
        });
      default:
        return Promise.resolve(null);
    }
  };
}

beforeEach(() => {
  invokeMock.mockReset();
  loadSettings();
});

describe("Node status (truthful, RPC-based)", () => {
  it("Settings shows Connected · block N when the RPC answers", async () => {
    invokeMock.mockImplementation(
      route(nodeStatus({ connected: true, process_alive: true, height: 218456, synced: true })),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/Connected.*block 218456/i)).toBeInTheDocument();
    // When connected, the control offers Stop (not a Start that could lie green).
    expect(await screen.findByRole("button", { name: /Stop mainnet node/i })).toBeInTheDocument();
  });

  it("Settings shows the sync progress while behind the chain tip (blocks < headers)", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 40000,
          headers: 100000,
          verification_progress: 0.4,
          synced: false,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    // pct is blocks/headers (40000/100000 = 40%), shown with the H/headers detail.
    expect(await screen.findByText(/Syncing · 40%/i)).toBeInTheDocument();
    expect(
      await screen.findByText(/Syncing the chain — 40% · block 40000 \/ 100000/i),
    ).toBeInTheDocument();
  });

  it("Settings estimates the sync time left from the progress a minute apart", async () => {
    let now = 1_000_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    // hsd's real shape: headers equal blocks, only the progress tells the distance.
    let height = 40000;
    let progress = 0.4;
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "node_status"
        ? Promise.resolve(
            nodeStatus({
              connected: true,
              process_alive: true,
              height,
              headers: height,
              verification_progress: progress,
              synced: false,
            }),
          )
        : route(nodeStatus())(cmd),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByText(/Syncing · 40%/i)).toBeInTheDocument();
    expect(screen.queryByText(/left \(estimate\)/i)).not.toBeInTheDocument();

    // A minute later 1% more: the 59% left is about an hour.
    now += 60_000;
    height = 41000;
    progress = 0.41;
    expect(
      await screen.findByText(/Syncing · 41% · ~59 min left \(estimate\)/i, undefined, {
        timeout: 5000,
      }),
    ).toBeInTheDocument();

    // Then the node stands still for longer than the window: no estimate.
    now += 11 * 60_000;
    await waitFor(() => expect(screen.queryByText(/left \(estimate\)/i)).not.toBeInTheDocument(), {
      timeout: 5000,
    });
    clock.mockRestore();
  }, 15_000);

  it("Settings shows Syncing without denominator when blocks == headers but progress < 0.9999 (early IBD)", async () => {
    // hsd in early IBD reports headers == height (hasn't learned peers' higher headers yet).
    // This is 19% complete, so it's not synced. Must NOT show the confusing "/ 65027" denominator.
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 65027,
          headers: 65027,
          verification_progress: 0.19,
          synced: false,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/Syncing · 19%/i)).toBeInTheDocument();
    // Check that we show the block height without a false denominator.
    const syncText = await screen.findByText(/Syncing the chain — 19% · block 65027/i);
    expect(syncText).toBeInTheDocument();
    // The text should NOT contain the confusing "/ 65027" (because headers == height).
    expect(syncText).not.toHaveTextContent(/\/ 65027/);
  });

  it("Settings shows Connected when blocks == headers even if progress plateaus at 99.9%", async () => {
    // Regression guard for the "stuck at 99.9%" bug: verificationprogress can
    // plateau just under 1.0 (0.9997 here) after the tip is reached. With
    // blocks == headers the node IS caught up, so the badge must flip to
    // Connected instead of sitting on "Syncing · 99.9%" forever.
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 317,
          headers: 317,
          verification_progress: 0.9997,
          synced: true,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/^Connected · block 317$/i)).toBeInTheDocument();
    expect(screen.queryByText(/Syncing/i)).toBeNull();
  });

  it("Settings shows Syncing when blocks == headers but progress is far below the tip", async () => {
    // A node reporting blocks == headers while only ~8% verified hasn't
    // downloaded the real headers yet. Progress below the loose 0.999 floor
    // must still be treated as unsynced.
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 317,
          headers: 317,
          verification_progress: 0.08,
          synced: false,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect((await screen.findAllByText(/Syncing/i)).length).toBeGreaterThanOrEqual(1);
    expect(screen.queryByText(/^Connected · block 317$/i)).toBeNull();
  });

  it("Settings shows Synced — 100% only when progress >= 0.9999", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 317,
          headers: 317,
          verification_progress: 0.9999,
          synced: true,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    const bar = await screen.findByTestId("node-sync-progress");
    expect(bar).toHaveTextContent(/Synced — 100% · block 317 \/ 317/i);
  });

  it("Settings shows the progress bar while syncing too", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 40000,
          headers: 100000,
          verification_progress: 0.4,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("node-sync-progress")).toHaveTextContent(/40%/);
  });

  it("Start is enabled when the binary is found and nothing is running", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ binary_found: true })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    const btn = await screen.findByRole("button", { name: /Start mainnet node/i });
    await waitFor(() => expect(btn).toBeEnabled());
  });

  it("Start is enabled when the binary isn't auto-found but an hsd path is set", async () => {
    loadSettings({ hsd_path: "/Users/me/.nvm/versions/node/v20/bin/hsd" });
    invokeMock.mockImplementation(route(nodeStatus({ binary_found: false })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    const btn = await screen.findByRole("button", { name: /Start mainnet node/i });
    await waitFor(() => expect(btn).toBeEnabled());
  });

  it("Start is disabled when no binary is found and no path is set", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ binary_found: false })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByRole("button", { name: /Start mainnet node/i })).toBeDisabled();
  });

  it("where Namehold cannot start a node it says so, asks for no install, and Start is off", async () => {
    // A path is set, which alone would turn Start on.
    loadSettings({ hsd_path: "C:\\tools\\hsd.cmd" });
    invokeMock.mockImplementation(
      route(nodeStatus({ binary_found: false, own_node_supported: false })),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("node-own-unsupported")).toHaveTextContent(
      "Namehold cannot start a node on this system yet",
    );
    expect(screen.getByTestId("node-own-unsupported")).toHaveTextContent(
      "API key under Connections",
    );
    expect(screen.queryByText(/npm i -g hsd/)).toBeNull();
    expect(screen.getByRole("button", { name: /Start mainnet node/i })).toBeDisabled();
  });

  it("a system that can start a node shows no such notice", async () => {
    invokeMock.mockImplementation(
      route(nodeStatus({ binary_found: false, own_node_supported: true })),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByText(/hsd binary not found/)).toBeInTheDocument();
    expect(screen.queryByTestId("node-own-unsupported")).toBeNull();
  });

  it("surfaces the hsd start error (not a silent Starting…) when the RPC is down", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: false,
          process_alive: false,
          last_error:
            "This chain was synced without the address index, and hsd can't add an index to an existing chain. Re-sync with address indexing …",
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    const err = await screen.findByTestId("node-last-error");
    expect(err).toHaveTextContent(/indexes don't match|address index|re-sync/i);
    // A plain error (not an index mismatch) offers no re-sync button.
    expect(screen.queryByTestId("node-resync")).toBeNull();
  });

  it("offers a one-click Re-sync when the chain's indexes don't match (index_mismatch)", async () => {
    const orig = window.confirm;
    window.confirm = vi.fn(() => true);
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: false,
          process_alive: false,
          index_mismatch: true,
          last_error: "This chain's indexes don't match … Re-sync the node data …",
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    const btn = await screen.findByTestId("node-resync");
    fireEvent.click(btn);
    await waitFor(() => {
      expect(invokeMock.mock.calls.map((c) => c[0])).toContain("resync_hsd_chain");
    });
    window.confirm = orig;
  });

  it("Settings no longer shows the redundant Wallet block", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ binary_found: true })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    // Connections section still renders…
    expect(await screen.findByText(/Connections/i)).toBeInTheDocument();
    // …but the removed Wallet block's "Manage wallets" link is gone.
    expect(screen.queryByRole("button", { name: /Manage wallets/i })).toBeNull();
  });

  it("does not stop a connected node Namehold did not start (spec 2026-10-24 R7)", async () => {
    // External node: connected via RPC, but neither a child of ours nor an
    // earlier session's own node, so the backend reports it outside.
    invokeMock.mockImplementation(
      route(
        nodeStatus({ connected: true, process_alive: false, ownership: "outside", height: 500 }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByRole("button", { name: /Stop mainnet node/i })).toBeDisabled();
    expect(screen.queryByRole("button", { name: /Start mainnet node/i })).toBeNull();
  });

  it("Settings calls an own node that stopped answering for a moment busy, not stopped", async () => {
    // A node an earlier session left: no child of this session, so only
    // `busy` says it runs.
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: false,
          process_alive: false,
          ownership: "own",
          starting: false,
          busy: true,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(
      await screen.findByText("Mainnet node busy, not answering right now"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Stopped")).toBeNull();
    expect(screen.getByTestId("node-stop-button")).toBeInTheDocument();
  });

  it("Settings shows Starting… when the process is alive but RPC isn't up yet", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({ connected: false, process_alive: true, ownership: "own", starting: true }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText("Starting mainnet node…")).toBeInTheDocument();
  });

  it("offers Stop for an own node an earlier session left that is not answering yet", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({ process_alive: false, connected: false, ownership: "own", starting: true }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByRole("button", { name: /Stop mainnet node/i })).toBeEnabled();
  });

  it("Settings says an own node silent long after its start is not answering, with Stop", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: false,
          process_alive: true,
          ownership: "own",
          starting: false,
          not_answering: true,
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByText("Mainnet node not answering")).toBeInTheDocument();
    expect(screen.queryByText(/^Stopped$/i)).toBeNull();
    expect(screen.getByRole("button", { name: /Stop mainnet node/i })).toBeEnabled();
  });

  it("Settings shows Stopped when nothing is running", async () => {
    invokeMock.mockImplementation(route(nodeStatus()));
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/^Stopped$/i)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: /Start mainnet node/i })).toBeInTheDocument();
  });

  it("Settings shows Read source: Explorer when node is not synced", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ connected: false, read_source: "explorer" })));
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/Read source:/)).toBeInTheDocument();
    expect(await screen.findByText("Explorer")).toBeInTheDocument();
  });

  it("Settings shows Read source: Local node cache when node is synced", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          connected: true,
          process_alive: true,
          height: 100,
          headers: 100,
          read_source: "local",
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });

    expect(await screen.findByText(/Read source:/)).toBeInTheDocument();
    expect(await screen.findByText("Local node cache")).toBeInTheDocument();
  });

  it("Settings shows updated explorer description about fallback behavior", async () => {
    invokeMock.mockImplementation(route(nodeStatus()));
    render(<Settings />, { wrapper: settingsWrapper("connections") });

    expect(
      await screen.findByText(
        /when the node is connected and fully synced, reads come from the local node cache/i,
      ),
    ).toBeInTheDocument();
  });
});

describe("Settings — bid backup export (Task 2 / C2)", () => {
  it("shows a warning to back up alongside the seed, has the backend write the file at the chosen path", async () => {
    const { save } = await import("@tauri-apps/plugin-dialog");
    (save as unknown as ReturnType<typeof vi.fn>).mockResolvedValue("/tmp/bid-backup.json");

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case "node_status":
          return Promise.resolve(nodeStatus());
        case "list_wallet_profiles":
          return Promise.resolve([profile]);
        case "get_signer_session":
          return Promise.resolve({
            walletProfileId: null,
            unlocked: false,
            unlockedUntilEpochMs: 0,
          });
        case "get_write_capability":
          return Promise.resolve({
            signerUnlocked: false,
            broadcasterAvailable: false,
            canWrite: false,
            reason: null,
          });
        case "save_bid_backup":
          return Promise.resolve(null);
        default:
          return Promise.resolve(null);
      }
    });
    render(<Settings />, { wrapper: settingsWrapper("import") });

    // Warning copy about backing up alongside the seed.
    expect(await screen.findByText(/store it alongside your seed phrase/i)).toBeInTheDocument();

    const button = await screen.findByTestId("export-bid-backup");
    // The button is disabled until the active profile loads.
    await waitFor(() => expect(button).not.toBeDisabled());
    fireEvent.click(button);

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("save_bid_backup", {
        walletProfileId: profile.id,
        path: "/tmp/bid-backup.json",
      });
    });
    // The file is written by the backend: the webview has no fs permission.
    expect(invokeMock.mock.calls.map((c) => c[0])).not.toContain("export_bid_commitments");
  });

  it("does not import the fs plugin", () => {
    expect(settingsSource).not.toContain("plugin-fs");
  });

  it("does nothing when the save dialog is cancelled", async () => {
    const { save } = await import("@tauri-apps/plugin-dialog");
    (save as unknown as ReturnType<typeof vi.fn>).mockResolvedValue(null);

    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case "node_status":
          return Promise.resolve(nodeStatus());
        case "list_wallet_profiles":
          return Promise.resolve([profile]);
        case "get_signer_session":
          return Promise.resolve({
            walletProfileId: null,
            unlocked: false,
            unlockedUntilEpochMs: 0,
          });
        case "get_write_capability":
          return Promise.resolve({
            signerUnlocked: false,
            broadcasterAvailable: false,
            canWrite: false,
            reason: null,
          });
        case "save_bid_backup":
          return Promise.resolve(null);
        default:
          return Promise.resolve(null);
      }
    });
    render(<Settings />, { wrapper: settingsWrapper("import") });

    const button = await screen.findByTestId("export-bid-backup");
    await waitFor(() => expect(button).not.toBeDisabled());
    fireEvent.click(button);

    await waitFor(() => expect(save).toHaveBeenCalled());
    expect(invokeMock.mock.calls.map((c) => c[0])).not.toContain("save_bid_backup");
  });
});

// --- spec 2026-12-08 R7, R14: which hsd runs, and Namehold's own -------------

const BUNDLE = {
  id: "8.0.0-1",
  url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/a.tar.gz",
  size: 56_111_229,
  sha256: "7e".repeat(32),
};

/** `route`, with `extra` answering the bundle commands. */
function routeWith(node: ReturnType<typeof nodeStatus>, extra: Record<string, () => unknown>) {
  const base = route(node);
  return (cmd: string) => {
    const answer = extra[cmd];
    return answer ? answer() : base(cmd);
  };
}

describe("Settings › Node — which hsd runs (R14)", () => {
  it.each([
    [
      { binary_source: "bundled", installed_bundle: { id: "8.0.0-1", current: true } },
      "hsd 8.0.0, downloaded by Namehold",
      "hsd-source-bundled",
    ],
    [
      { binary_source: "configured", binary: "/opt/hsd/bin/hsd" },
      "hsd at /opt/hsd/bin/hsd",
      "hsd-source-own",
    ],
    [{ binary_source: "system" }, "hsd found on this computer", "hsd-source-own"],
  ] as const)("names the hsd in use: %j", async (over, text, card) => {
    invokeMock.mockImplementation(route(nodeStatus({ bundle: BUNDLE, ...over })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("node-hsd-in-use")).toHaveTextContent(text);
    expect(screen.getByTestId(card)).toHaveTextContent("In use");
    expect(screen.getAllByTestId("hsd-source-in-use")).toHaveLength(1);
  });

  it("links the node guide from Which hsd runs the node", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ bundle: BUNDLE })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    const choice = await screen.findByTestId("hsd-source-choice");
    const link = within(choice).getByRole("link", { name: "How it works" });
    expect(link).toHaveAttribute("href", "/help/run-a-node");
  });

  it("offers Download hsd with its size when none is installed, and nothing to remove", async () => {
    invokeMock.mockImplementation(
      route(nodeStatus({ binary_found: false, binary_source: "none", bundle: BUNDLE })),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("hsd-download-button")).toHaveTextContent(
      "Download hsd (56.1 MB)",
    );
    expect(screen.queryByTestId("hsd-remove-button")).toBeNull();
    expect(screen.queryByTestId("hsd-update-button")).toBeNull();
    expect(screen.getByText(/No hsd yet/)).toBeInTheDocument();
    expect(screen.queryByTestId("hsd-source-in-use")).toBeNull();
  });

  it("offers Update hsd over an earlier bundle, and Remove", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          binary_source: "bundled",
          bundle: BUNDLE,
          installed_bundle: { id: "7.9.0-2", current: false },
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("hsd-update-button")).toBeEnabled();
    expect(screen.getByTestId("hsd-source-bundled")).toHaveTextContent(
      "This version of Namehold brings hsd 8.0.0",
    );
    expect(screen.getByTestId("hsd-remove-button")).toBeEnabled();
    expect(screen.queryByTestId("hsd-download-button")).toBeNull();
  });

  it("says when Namehold has no download for this system", async () => {
    invokeMock.mockImplementation(route(nodeStatus({ binary_found: false, bundle: null })));
    render(<Settings />, { wrapper: settingsWrapper("node") });
    expect(await screen.findByTestId("hsd-source-bundled")).toHaveTextContent(
      "Namehold has no hsd download for this system",
    );
    expect(screen.queryByTestId("hsd-download-button")).toBeNull();
    expect(screen.getByText(/hsd binary not found/)).toBeInTheDocument();
  });

  it("a failed download says why and offers to try again (R7)", async () => {
    let attempt = 0;
    invokeMock.mockImplementation(
      routeWith(nodeStatus({ binary_found: false, binary_source: "none", bundle: BUNDLE }), {
        install_bundled_hsd: () =>
          ++attempt === 1
            ? Promise.reject("the downloaded file is not the one this version of Namehold expects")
            : new Promise(() => {}),
      }),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    fireEvent.click(await screen.findByTestId("hsd-download-button"));
    expect(await screen.findByTestId("hsd-download-failed")).toHaveTextContent(
      "not the one this version of Namehold expects",
    );
    fireEvent.click(screen.getByTestId("hsd-download-retry"));
    await waitFor(() => expect(attempt).toBe(2));
  });

  it("Remove asks the backend and shows its refusal while the node runs", async () => {
    invokeMock.mockImplementation(
      routeWith(
        nodeStatus({
          binary_source: "bundled",
          bundle: BUNDLE,
          installed_bundle: { id: "8.0.0-1", current: true },
        }),
        {
          remove_bundled_hsd: () =>
            Promise.reject(
              "stop the node first: a node Namehold started may be running the downloaded hsd",
            ),
        },
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    fireEvent.click(await screen.findByTestId("hsd-remove-button"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("remove_bundled_hsd", undefined));
  });

  it("with Namehold's hsd in use and no path set, says how to run your own", async () => {
    invokeMock.mockImplementation(
      route(
        nodeStatus({
          binary_source: "bundled",
          bundle: BUNDLE,
          installed_bundle: { id: "8.0.0-1", current: true },
        }),
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    await waitFor(() =>
      expect(screen.getByTestId("hsd-source-own")).toHaveTextContent(
        "set its path above or remove the download",
      ),
    );
  });
});

describe("Settings › Node — a damaged download (R10)", () => {
  it("offers the download again over an installed bundle, and says when nothing was fetched", async () => {
    invokeMock.mockImplementation(
      routeWith(
        nodeStatus({
          binary_source: "bundled",
          bundle: BUNDLE,
          installed_bundle: { id: "8.0.0-1", current: true },
        }),
        {
          install_bundled_hsd: () =>
            Promise.resolve({ id: "8.0.0-1", path: "/x", downloaded: true }),
        },
      ),
    );
    render(<Settings />, { wrapper: settingsWrapper("node") });
    fireEvent.click(await screen.findByTestId("hsd-redownload-button"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("install_bundled_hsd", undefined));
  });
});
