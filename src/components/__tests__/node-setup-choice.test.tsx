/**
 * Spec 2026-12-08 R7, R13: wherever sending needs a node and this computer
 * has no hsd, the app offers three ways on (download Namehold's hsd, your own
 * hsd, a remote node), light mode first.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import type { ReactNode } from "react";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));

import { NodeSetupChoice, localNodeSettings } from "../NodeSetupChoice";
import { ReadinessPill } from "../shell/ReadinessPill";
import { exchangeNeedsNodeSetup } from "../exchange/ExchangePage";
import { useUiStore } from "../../stores/ui";
import { loadSettings } from "../../test/fixtures/settings";

const BUNDLE = {
  id: "8.0.0-1",
  url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/a.tar.gz",
  size: 56_111_229,
  sha256: "7e".repeat(32),
};
const profile = {
  id: "p1",
  label: "Primary",
  network: "mainnet",
  kind: "mnemonic_hot",
  watchOnly: false,
  hasPassphrase: true,
  active: true,
  receiveAddress: "hs1qx",
};

function node(over: Record<string, unknown> = {}) {
  return {
    binary: "hsd",
    binary_found: false,
    binary_source: "none",
    bundle: BUNDLE,
    installed_bundle: null,
    network: "main",
    process_alive: false,
    ownership: "none",
    starting: false,
    connected: false,
    height: null,
    verification_progress: null,
    headers: null,
    synced: false,
    read_source: "explorer",
    node_mode: "full",
    last_error: null,
    index_mismatch: false,
    data_dir: "/x",
    version: null,
    ...over,
  };
}

function route(n: ReturnType<typeof node>, extra: Record<string, () => unknown> = {}) {
  return (cmd: string) => {
    const answer = extra[cmd];
    if (answer) return answer();
    switch (cmd) {
      case "node_status":
        return Promise.resolve(n);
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

function Where() {
  const loc = useLocation();
  return <div data-testid="where">{loc.pathname + loc.search}</div>;
}

function wrapper() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <Routes>
            <Route path="*" element={<>{children}</>} />
          </Routes>
          <Where />
        </MemoryRouter>
      </QueryClientProvider>
    );
  };
}

const calls = () => invokeMock.mock.calls.map((c) => c[0] as string);

beforeEach(() => {
  invokeMock.mockReset();
  loadSettings();
  useUiStore.setState({ readinessOpen: false, walletMenuOpen: false, walletsDialog: null });
});

describe("NodeSetupChoice", () => {
  it("offers the three ways, light mode picked and its limits said, the full node beside it", async () => {
    invokeMock.mockImplementation(route(node()));
    render(<NodeSetupChoice />, { wrapper: wrapper() });
    expect(await screen.findByTestId("node-setup-here")).toHaveTextContent(
      "Download hsd from Namehold",
    );
    expect(screen.getByTestId("node-setup-here")).toHaveTextContent("about 56 MB");
    expect(screen.getByTestId("node-setup-mode-spv")).toBeChecked();
    expect(screen.getByTestId("node-setup-here")).toHaveTextContent("Light mode (recommended)");
    expect(screen.getByTestId("node-setup-here")).toHaveTextContent("peers can tell");
    expect(screen.getByTestId("node-setup-here")).toHaveTextContent(
      "Switch between them any time in Settings › Connections",
    );
    expect(screen.getByTestId("node-setup-run")).toHaveTextContent(
      "Download hsd and start light mode",
    );
    expect(screen.getByTestId("node-setup-own")).toBeInTheDocument();
    expect(screen.getByTestId("node-setup-remote-button")).toBeInTheDocument();
  });

  it("downloads, then saves light mode for the wallet's network, then starts the node", async () => {
    invokeMock.mockImplementation(
      route(node(), {
        install_bundled_hsd: () => Promise.resolve({ id: "8.0.0-1", path: "/x", downloaded: true }),
        start_hsd: () => Promise.resolve({ connected: false }),
      }),
    );
    render(<NodeSetupChoice />, { wrapper: wrapper() });
    await waitFor(() => expect(screen.getByTestId("node-setup-run")).toBeEnabled());
    fireEvent.click(screen.getByTestId("node-setup-run"));
    await waitFor(() => expect(calls()).toContain("start_hsd"));
    const order = calls().filter((c) =>
      ["install_bundled_hsd", "update_protected_settings", "start_hsd"].includes(c),
    );
    expect(order).toEqual(["install_bundled_hsd", "update_protected_settings", "start_hsd"]);
    expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
      changes: [{ key: "node_mode.main", value: "spv" }],
    });
  });

  it("a failed download says why, saves and starts nothing, and offers to try again", async () => {
    invokeMock.mockImplementation(
      route(node(), {
        install_bundled_hsd: () => Promise.reject("download failed: connection reset"),
      }),
    );
    render(<NodeSetupChoice />, { wrapper: wrapper() });
    await waitFor(() => expect(screen.getByTestId("node-setup-run")).toBeEnabled());
    fireEvent.click(screen.getByTestId("node-setup-run"));
    expect(await screen.findByTestId("hsd-download-failed")).toHaveTextContent("connection reset");
    expect(screen.getByTestId("hsd-download-retry")).toBeInTheDocument();
    expect(calls()).not.toContain("update_protected_settings");
    expect(calls()).not.toContain("start_hsd");
  });

  it("with an hsd here it only switches to this computer's node and starts it", async () => {
    invokeMock.mockImplementation(
      route(node({ binary_found: true, binary_source: "system" }), {
        start_hsd: () => Promise.resolve({ connected: true }),
      }),
    );
    render(<NodeSetupChoice defaultMode="local_full" />, { wrapper: wrapper() });
    expect(await screen.findByTestId("node-setup-here")).toHaveTextContent(
      "Run a node on this computer",
    );
    await waitFor(() =>
      expect(screen.getByTestId("node-setup-run")).toHaveTextContent("Start full node"),
    );
    fireEvent.click(screen.getByTestId("node-setup-run"));
    await waitFor(() => expect(calls()).toContain("start_hsd"));
    expect(calls()).not.toContain("install_bundled_hsd");
  });

  it("My own hsd and Remote node open their Settings sections", async () => {
    invokeMock.mockImplementation(route(node()));
    render(<NodeSetupChoice />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("node-setup-own-button"));
    expect(screen.getByTestId("where")).toHaveTextContent("/settings?section=node");
    fireEvent.click(screen.getByTestId("node-setup-remote-button"));
    expect(screen.getByTestId("where")).toHaveTextContent("/settings?section=connections");
  });

  it("where a remote node is refused it says why instead of offering one", async () => {
    invokeMock.mockImplementation(route(node()));
    render(
      <NodeSetupChoice
        defaultMode="local_full"
        allowRemote={false}
        remoteRefusedWhy="Not for the exchange."
      />,
      { wrapper: wrapper() },
    );
    expect(await screen.findByTestId("node-setup-remote-refused")).toHaveTextContent(
      "Not for the exchange.",
    );
    expect(screen.queryByTestId("node-setup-remote-button")).toBeNull();
    expect(screen.getByTestId("node-setup-mode-full")).toBeChecked();
  });

  it("without a download for this system it says to install hsd", async () => {
    invokeMock.mockImplementation(route(node({ bundle: null })));
    render(<NodeSetupChoice />, { wrapper: wrapper() });
    expect(await screen.findByTestId("node-setup-here")).toHaveTextContent("install hsd yourself");
    expect(screen.queryByTestId("node-setup-run")).toBeNull();
  });
});

describe("localNodeSettings", () => {
  it("writes the node mode under the wallet's network, or app-wide with none", () => {
    expect(localNodeSettings("local_spv", "regtest")).toEqual({
      chain_source: "local_node",
      "node_mode.regtest": "spv",
    });
    expect(localNodeSettings("local_full", "mainnet")).toEqual({
      chain_source: "local_node",
      "node_mode.main": "full",
    });
    expect(localNodeSettings("local_spv", null)).toEqual({
      chain_source: "local_node",
      node_mode: "spv",
    });
  });
});

describe("ReadinessPill without hsd", () => {
  it("offers Set up a node in place of a Start that cannot work", async () => {
    invokeMock.mockImplementation(route(node()));
    render(<ReadinessPill />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("readiness-pill"));
    const setup = await screen.findByTestId("readiness-node-setup");
    expect(screen.queryByTestId("readiness-node-start")).toBeNull();
    expect(screen.getByText("No hsd on this computer")).toBeInTheDocument();
    // The pill and the panel's head say the same, not "start it".
    expect(screen.getByTestId("readiness-pill")).toHaveTextContent("no hsd here");
    expect(screen.getByTestId("readiness-popover")).toHaveTextContent(
      "This computer has no hsd to run your node",
    );
    expect(screen.getByTestId("readiness-popover")).not.toHaveTextContent("Start it");
    fireEvent.click(setup);
    expect(await screen.findByTestId("readiness-node-setup-choice")).toBeInTheDocument();
  });

  it("a read-only wallet with hsd here is offered a node too", async () => {
    loadSettings({ chain_source: "explorer" });
    invokeMock.mockImplementation(route(node({ binary_found: true, binary_source: "system" })));
    render(<ReadinessPill />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("readiness-pill"));
    expect(await screen.findByTestId("readiness-node-setup")).toBeInTheDocument();
    expect(screen.getByText("Read-only: no node to send through")).toBeInTheDocument();
    expect(screen.getByTestId("readiness-popover")).toHaveTextContent(
      "This wallet reads from the explorer and has no node to send through",
    );
  });

  it("with hsd here and a local node, Start stays", async () => {
    invokeMock.mockImplementation(route(node({ binary_found: true, binary_source: "system" })));
    render(<ReadinessPill />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("readiness-pill"));
    expect(await screen.findByTestId("readiness-node-start")).toBeInTheDocument();
    expect(screen.queryByTestId("readiness-node-setup")).toBeNull();
  });
});

describe("exchangeNeedsNodeSetup", () => {
  const NEEDS_NODE =
    "The exchange needs a node: an explorer cannot check a lock. A full node takes about 125 GB and a day or more to sync the first time.";
  const NEEDS_LOCAL =
    "The exchange needs a node on this computer: a remote node could show a fake lock and learn your secret.";
  const NEEDS_SENDING =
    "The exchange needs Namehold's local node, or your own hsd on this computer, able to send.";
  it.each([
    [NEEDS_NODE, true, true],
    [NEEDS_LOCAL, true, true],
    [NEEDS_SENDING, false, true],
    [NEEDS_SENDING, true, false],
    [NEEDS_SENDING, undefined, false],
    [
      'In light mode the exchange is off: it needs the setting "Exchange in light mode (experimental)", turned on in Settings › Advanced.',
      false,
      true,
    ],
    [
      'In light mode the exchange is off: it needs the setting "Exchange in light mode (experimental)", turned on in Settings › Advanced.',
      true,
      false,
    ],
    ["The exchange needs a wallet whose recovery phrase is on this computer.", false, false],
  ] as const)("%s (hsd here: %s) → %s", (refusal, hsdHere, want) => {
    expect(exchangeNeedsNodeSetup(refusal, hsdHere)).toBe(want);
  });
});
