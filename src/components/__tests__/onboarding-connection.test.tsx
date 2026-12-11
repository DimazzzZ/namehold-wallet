/**
 * Onboarding — Connection choice step ("How do you want to connect?").
 *
 * The first-run flow now includes a connection choice before wallet creation.
 * This test verifies each option persists the right settings (the connection
 * settings through the confirmed `update_protected_settings`) and advances to
 * the wallet form.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
// The download's progress event: the test sends it through `emitProgress`.
let progressHandler: ((e: { payload: { received: number; total: number } }) => void) | null = null;
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_event: string, handler: typeof progressHandler) => {
    progressHandler = handler;
    return Promise.resolve(() => {
      progressHandler = null;
    });
  },
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));

import { Onboarding } from "../Onboarding";
import { loadSettings } from "../../test/fixtures/settings";

function wrapper() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return function Wrapper({ children }: { children: ReactNode }) {
    return <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  };
}

beforeEach(() => {
  invokeMock.mockReset();
  // Route by command name: check_node_connection returns the probe result,
  // the settings writes are no-ops, everything else returns a generic success.
  invokeMock.mockImplementation((cmd: string) => {
    if (cmd === "check_node_connection") {
      return Promise.resolve({
        reachable: true,
        height: 100,
        headers: 100,
        synced: true,
        network: "main",
        networkMatches: null,
        error: null,
      });
    }
    if (cmd === "update_setting" || cmd === "update_protected_settings") {
      return Promise.resolve(undefined);
    }
    return Promise.resolve({ id: "p1", label: "Primary" });
  });
  // `saveAll` early-returns when settings are null, so seed a full settings
  // object (mirrors what `load()` produces from DEFAULT_SETTINGS). This flow
  // starts before onboarding is complete, unlike most other component tests.
  loadSettings({ onboarding_complete: "false" });
});

/** The remote node's fields are there only once its card was chosen. */
function openRemoteForm() {
  fireEvent.click(screen.getByTestId("choose-remote-button"));
}

/** The default routing of `beforeEach`, with `node_status` answering `status`. */
function withNodeStatus(status: Record<string, unknown>) {
  const base = invokeMock.getMockImplementation()!;
  invokeMock.mockImplementation((cmd: string, ...rest: unknown[]) =>
    cmd === "node_status" ? Promise.resolve(status) : base(cmd, ...rest),
  );
}

describe("Onboarding — what this computer can run", () => {
  it("says hsd is missing on both choices that run it, and still lets them be chosen", async () => {
    withNodeStatus({ binary_found: false, own_node_supported: true });
    render(<Onboarding />, { wrapper: wrapper() });
    const note = "hsd is not installed on this computer";
    await waitFor(() => expect(screen.getByTestId("select-local-button")).toHaveTextContent(note));
    expect(screen.getByTestId("select-spv-button")).toHaveTextContent(note);
    expect(screen.getByTestId("select-spv-button")).toHaveTextContent("npm i -g hsd");
    expect(screen.getByTestId("select-spv-button")).toBeEnabled();
    // Without hsd nothing is a quick start, and nothing here is the default.
    expect(screen.getByTestId("select-spv-button")).not.toHaveTextContent("quick start");
    expect(screen.getByTestId("select-local-button")).not.toHaveTextContent("(best privacy)");
  });

  it("says nothing about hsd when it is installed", async () => {
    withNodeStatus({ binary_found: true, own_node_supported: true });
    render(<Onboarding />, { wrapper: wrapper() });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("node_status", undefined));
    await new Promise((r) => setTimeout(r, 20));
    // Light mode is the recommended start, listed first, with its limits and
    // the way to a full node; the full node keeps its own reason.
    expect(screen.getByTestId("select-spv-button")).toHaveTextContent("recommended, quick start");
    expect(screen.getByTestId("select-spv-button")).toHaveTextContent(
      "Switch to a full node any time in Settings › Connections",
    );
    expect(screen.getByTestId("select-local-button")).toHaveTextContent("(best privacy)");
    expect(
      screen
        .getByTestId("select-spv-button")
        .compareDocumentPosition(screen.getByTestId("select-local-button")) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(screen.queryByText(/hsd is not installed/)).toBeNull();
    for (const id of ["select-local-button", "select-spv-button"]) {
      expect(screen.getByTestId(id)).not.toHaveTextContent("Not available");
      expect(screen.getByTestId(id)).toHaveTextContent(/sync/);
      expect(screen.getByTestId(id)).not.toHaveClass("order-last");
    }
    expect(screen.queryByTestId("own-node-unsupported")).toBeNull();
  });

  it("where Namehold cannot run a node, the two node choices are off and say why", async () => {
    withNodeStatus({ binary_found: false, own_node_supported: false });
    render(<Onboarding />, { wrapper: wrapper() });
    expect(await screen.findByTestId("own-node-unsupported")).toHaveTextContent(
      "Namehold cannot start a node of its own on this system yet",
    );
    for (const id of ["select-local-button", "select-spv-button"]) {
      expect(screen.getByTestId(id)).toBeDisabled();
      expect(screen.getByTestId(id)).toHaveTextContent("Not available on this system");
      // No description of a choice that cannot be made.
      expect(screen.getByTestId(id)).not.toHaveTextContent(/sync/);
      // Listed after the two choices that work here.
      expect(screen.getByTestId(id)).toHaveClass("order-last");
    }
    expect(screen.getByTestId("choose-remote-button")).toBeEnabled();
    expect(screen.getByTestId("select-explorer-button")).toBeEnabled();
    // The reason given is the system, not a missing install.
    expect(screen.queryByText(/hsd is not installed/)).toBeNull();
    fireEvent.click(screen.getByTestId("select-spv-button"));
    expect(invokeMock).not.toHaveBeenCalledWith("update_protected_settings", expect.anything());
  });

  it("offers to go on without a node, read-only", async () => {
    withNodeStatus({ binary_found: false, own_node_supported: false });
    render(<Onboarding />, { wrapper: wrapper() });
    const readOnly = screen.getByTestId("select-explorer-button");
    expect(readOnly).toHaveTextContent("Without a node (read-only)");
    expect(screen.getByTestId("explorer-note")).toHaveTextContent("cannot send");
    fireEvent.click(readOnly);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
        changes: [{ key: "chain_source", value: "explorer" }],
      }),
    );
    await waitFor(() => expect(screen.getByText(/Welcome to Namehold/i)).toBeInTheDocument());
  });
});

describe("Onboarding — Connection choice", () => {
  it("marks no choice and shows no remote form until the remote card is picked", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    const remote = screen.getByTestId("choose-remote-button");
    expect(remote).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("remote-node-form")).toBeNull();
    expect(screen.queryByTestId("select-remote-button")).toBeNull();

    fireEvent.click(remote);
    expect(remote).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByTestId("remote-url-input")).toBeInTheDocument();
    // Picking the card only opens the form: nothing is saved, the step stays.
    expect(invokeMock).not.toHaveBeenCalledWith("update_protected_settings", expect.anything());
    expect(screen.getByText(/How do you want to connect\?/i)).toBeInTheDocument();

    fireEvent.click(remote);
    expect(screen.queryByTestId("remote-node-form")).toBeNull();
  });

  it("renders the connection choice step first", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    expect(screen.getByText(/How do you want to connect\?/i)).toBeInTheDocument();
    expect(screen.getByTestId("select-local-button")).toBeInTheDocument();
    expect(screen.getByTestId("select-spv-button")).toBeInTheDocument();
  });

  it("offers light mode as a quick start that sends", () => {
    render(<Onboarding />, { wrapper: wrapper() });
    const card = screen.getByTestId("select-spv-button");
    expect(card).toHaveTextContent("Light mode");
    expect(card).toHaveTextContent(/sends/i);
    expect(card).not.toHaveTextContent(/read-only/i);
  });

  // The connection settings are protected: they go to the backend only in
  // `update_protected_settings` (confirmed in the secure window), and only
  // those that differ from what is stored.
  it("local node selection over the stored defaults asks nothing and advances", async () => {
    render(<Onboarding />, { wrapper: wrapper() });

    fireEvent.click(screen.getByTestId("select-local-button"));

    await waitFor(() => screen.getByText(/Create a new wallet/i));
    expect(invokeMock).not.toHaveBeenCalledWith("update_protected_settings", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
  });

  it("local node selection sends the changed connection settings to be confirmed", async () => {
    loadSettings({ onboarding_complete: "false", chain_source: "remote_node", node_mode: "spv" });
    render(<Onboarding />, { wrapper: wrapper() });

    fireEvent.click(screen.getByTestId("select-local-button"));

    await waitFor(() => screen.getByText(/Create a new wallet/i));
    expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
      changes: [
        { key: "chain_source", value: "local_node" },
        { key: "node_mode", value: "full" },
      ],
    });
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
  });

  it("SPV selection sends node_mode to be confirmed and advances to wallet form", async () => {
    render(<Onboarding />, { wrapper: wrapper() });

    fireEvent.click(screen.getByTestId("select-spv-button"));

    await waitFor(() => screen.getByText(/Create a new wallet/i));
    expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
      changes: [{ key: "node_mode", value: "spv" }],
    });
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
  });

  // Each option: a declined confirmation saves nothing and keeps the step.
  async function expectDeclinedStay() {
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", expect.anything()),
    );
    // Give a wrong advance the chance to render before asserting it did not.
    await new Promise((r) => setTimeout(r, 0));
    expect(screen.getByText(/How do you want to connect\?/i)).toBeInTheDocument();
    expect(screen.queryByText(/Create a new wallet/i)).toBeNull();
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
  }

  function declineConfirmations() {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "update_protected_settings") return Promise.reject("Confirmation declined");
      if (cmd === "check_node_connection") {
        return Promise.resolve({
          reachable: true,
          height: 100,
          headers: 100,
          synced: true,
          network: "main",
          networkMatches: null,
          error: null,
        });
      }
      return Promise.resolve(undefined);
    });
  }

  it("a declined confirmation of SPV saves nothing and stays on the connection step", async () => {
    declineConfirmations();
    render(<Onboarding />, { wrapper: wrapper() });
    fireEvent.click(screen.getByTestId("select-spv-button"));
    await expectDeclinedStay();
  });

  it("a declined confirmation of the local node saves nothing and stays on the step", async () => {
    loadSettings({ onboarding_complete: "false", chain_source: "remote_node" });
    declineConfirmations();
    render(<Onboarding />, { wrapper: wrapper() });
    fireEvent.click(screen.getByTestId("select-local-button"));
    await expectDeclinedStay();
  });

  it("a declined confirmation of a remote node saves nothing and stays on the step", async () => {
    declineConfirmations();
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://node.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() => expect(screen.getByTestId("select-remote-button")).not.toBeDisabled());
    fireEvent.click(screen.getByTestId("select-remote-button"));
    await expectDeclinedStay();
  });

  it("a value the backend refuses is shown and keeps the connection step", async () => {
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "update_protected_settings"
        ? Promise.reject("Invalid input: the node is refused")
        : Promise.resolve(undefined),
    );
    render(<Onboarding />, { wrapper: wrapper() });
    fireEvent.click(screen.getByTestId("select-spv-button"));
    expect(await screen.findByTestId("connection-save-error")).toHaveTextContent(
      "the node is refused",
    );
    expect(screen.getByTestId("select-spv-button")).toBeInTheDocument();
  });

  it("remote node requires test before continuing", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();

    // Fill in the remote URL.
    const urlInput = screen.getByTestId("remote-url-input") as HTMLInputElement;
    fireEvent.change(urlInput, { target: { value: "http://example.com:12037" } });

    // Try to continue without testing — should be blocked.
    const continueBtn = screen.getByTestId("select-remote-button");
    expect(continueBtn).toBeDisabled();

    // Mock a successful connection check.
    invokeMock.mockResolvedValueOnce({
      reachable: true,
      height: 100,
      headers: 100,
      synced: true,
      network: "main",
      networkMatches: null,
      error: null,
    });

    // Test the connection.
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() => expect(screen.getByTestId("connection-success")).toBeInTheDocument());

    // Now the continue button should be enabled.
    expect(continueBtn).not.toBeDisabled();

    // Click continue: the changed connection settings go in one confirmed
    // call (node_mode "full", an empty API key and no remote sending are
    // what is stored already, so they are not sent).
    fireEvent.click(continueBtn);
    await waitFor(() => screen.getByText(/Create a new wallet/i));
    expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
      changes: [
        { key: "chain_source", value: "remote_node" },
        { key: "node_rpc_url", value: "http://example.com:12037" },
      ],
    });
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
  });

  it("failed probe shows the node's reason and keeps Continue disabled", async () => {
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "check_node_connection"
        ? Promise.resolve({
            reachable: false,
            height: null,
            headers: null,
            synced: false,
            network: null,
            networkMatches: null,
            error: "connection refused",
          })
        : Promise.resolve(undefined),
    );
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://node.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() =>
      expect(screen.getByTestId("connection-error")).toHaveTextContent("connection refused"),
    );
    expect(screen.getByTestId("select-remote-button")).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("update_protected_settings", expect.anything());
  });

  // G1: the connection step now lifts the network picker up front and threads
  // it into `check_node_connection`, so the backend can compare the node's
  // chain against the network the user just picked — even before any wallet
  // profile exists. This test pins that end-to-end: pick a network, probe a
  // node on a different chain, warning shows, Continue stays disabled.
  it("a reachable node on the wrong network keeps Continue disabled", async () => {
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "check_node_connection"
        ? Promise.resolve({
            reachable: true,
            height: 100,
            headers: 100,
            synced: true,
            network: "testnet",
            networkMatches: false,
            error: null,
          })
        : Promise.resolve(undefined),
    );
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://node.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    // Reachable — the green line shows — but the mismatch warning must appear
    // and Continue must stay closed.
    await waitFor(() =>
      expect(screen.getByTestId("connection-network-mismatch")).toHaveTextContent(/mismatch/i),
    );
    expect(screen.getByTestId("connection-success")).toBeInTheDocument();
    expect(screen.getByTestId("select-remote-button")).toBeDisabled();
    expect(invokeMock).not.toHaveBeenCalledWith("update_setting", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("update_protected_settings", expect.anything());
  });

  it("editing the URL after a successful probe invalidates it and disables Continue", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://a.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() => expect(screen.getByTestId("connection-success")).toBeInTheDocument());
    const continueBtn = screen.getByTestId("select-remote-button");
    expect(continueBtn).not.toBeDisabled();

    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://b.example.com:12037" },
    });
    expect(screen.queryByTestId("connection-success")).toBeNull();
    expect(continueBtn).toBeDisabled();
  });

  it("editing the API key after a successful probe invalidates it too", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://a.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() => expect(screen.getByTestId("connection-success")).toBeInTheDocument());

    fireEvent.change(screen.getByTestId("remote-api-key-input"), { target: { value: "k2" } });
    expect(screen.queryByTestId("connection-success")).toBeNull();
    expect(screen.getByTestId("select-remote-button")).toBeDisabled();
  });

  // G1: the picked network is passed to the backend as `expectedNetwork`.
  it("threads the selected network into the connection probe", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("onboarding-network-select"), {
      target: { value: "testnet" },
    });
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://node.example.com:13037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        "check_node_connection",
        expect.objectContaining({ expectedNetwork: "testnet" }),
      ),
    );
  });

  // G1: changing the network after a green probe must invalidate it — a node
  // proven on mainnet is not proven on testnet.
  it("changing the network invalidates a prior successful probe", async () => {
    render(<Onboarding />, { wrapper: wrapper() });
    openRemoteForm();
    fireEvent.change(screen.getByTestId("remote-url-input"), {
      target: { value: "https://node.example.com:12037" },
    });
    fireEvent.click(screen.getByTestId("test-connection-button"));
    await waitFor(() => expect(screen.getByTestId("connection-success")).toBeInTheDocument());
    expect(screen.getByTestId("select-remote-button")).not.toBeDisabled();

    fireEvent.change(screen.getByTestId("onboarding-network-select"), {
      target: { value: "regtest" },
    });
    expect(screen.queryByTestId("connection-success")).toBeNull();
    expect(screen.getByTestId("select-remote-button")).toBeDisabled();
  });
});

// --- spec 2026-12-08 R7, R13: no hsd here, and Namehold has one to download ---

const BUNDLE = {
  id: "8.0.0-1",
  url: "https://github.com/DimazzzZ/namehold-hsd/releases/download/hsd-bundle-8.0.0-1/a.tar.gz",
  size: 56_111_229,
  sha256: "7e".repeat(32),
};

/**
 * No hsd, a bundle to download; `install` answers `install_bundled_hsd`.
 * Returns the order the commands were called in.
 */
function withBundleOffer(install: () => Promise<unknown>) {
  withNodeStatus({ binary_found: false, own_node_supported: true, bundle: BUNDLE });
  const base = invokeMock.getMockImplementation()!;
  invokeMock.mockImplementation((cmd: string, ...rest: unknown[]) =>
    cmd === "install_bundled_hsd"
      ? install()
      : cmd === "cancel_bundled_hsd_download"
        ? Promise.resolve(undefined)
        : base(cmd, ...rest),
  );
}

const savedSettings = () =>
  invokeMock.mock.calls.filter(([cmd]) => cmd === "update_protected_settings");

describe("Onboarding — Namehold downloads hsd (R13)", () => {
  it("says the node choices download hsd, with the pinned size, in place of the install note", async () => {
    withBundleOffer(() => new Promise(() => {}));
    render(<Onboarding />, { wrapper: wrapper() });
    await waitFor(() =>
      expect(screen.getByTestId("select-spv-button")).toHaveTextContent(
        "Namehold downloads hsd for this (about 56 MB)",
      ),
    );
    expect(screen.getByTestId("select-local-button")).toHaveTextContent("about 56 MB");
    expect(screen.queryByText(/hsd is not installed/)).toBeNull();
    // Both are real choices here again.
    expect(screen.getByTestId("select-spv-button")).toHaveTextContent("quick start");
    expect(screen.getByTestId("select-local-button")).toHaveTextContent("(best privacy)");
  });

  it("downloads first and saves the choice only once hsd is installed", async () => {
    let finish: (v: unknown) => void = () => {};
    withBundleOffer(() => new Promise((r) => (finish = r)));
    render(<Onboarding />, { wrapper: wrapper() });
    await screen.findAllByTestId("hsd-download-note");
    fireEvent.click(screen.getByTestId("select-spv-button"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("install_bundled_hsd", undefined));
    await waitFor(() => expect(progressHandler).not.toBeNull());
    act(() => progressHandler!({ payload: { received: 28_000_000, total: BUNDLE.size } }));
    const bar = await screen.findByTestId("hsd-download-progress");
    expect(bar).toHaveTextContent("28.0 of 56.1 MB");
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "49");
    expect(screen.getByTestId("onboarding-hsd-download")).toHaveTextContent("hsd for Light mode");
    // Nothing saved yet; the node choices wait, the read-only one does not.
    expect(savedSettings()).toHaveLength(0);
    expect(screen.getByTestId("select-spv-button")).toBeDisabled();
    expect(screen.getByTestId("select-explorer-button")).toBeEnabled();

    await act(async () => finish({ id: "8.0.0-1", path: "/x", downloaded: true }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
        changes: expect.arrayContaining([{ key: "node_mode", value: "spv" }]),
      }),
    );
  });

  it("a_failed_download_keeps_the_choice_open_and_says_why", async () => {
    let attempt = 0;
    withBundleOffer(() =>
      ++attempt === 1
        ? Promise.reject("download failed: connection reset")
        : Promise.resolve({ id: "8.0.0-1", path: "/x", downloaded: true }),
    );
    render(<Onboarding />, { wrapper: wrapper() });
    await screen.findAllByTestId("hsd-download-note");
    fireEvent.click(screen.getByTestId("select-local-button"));

    const failed = await screen.findByTestId("hsd-download-failed");
    expect(failed).toHaveTextContent("download failed: connection reset");
    // Still on the choice: nothing saved, every choice open.
    expect(savedSettings()).toHaveLength(0);
    expect(screen.getByText("How do you want to connect?")).toBeInTheDocument();
    for (const id of ["select-local-button", "select-spv-button", "select-explorer-button"]) {
      expect(screen.getByTestId(id)).toBeEnabled();
    }

    // Try again downloads for the same choice, then goes on (the stored
    // defaults are the local full node already, so nothing needs confirming).
    fireEvent.click(screen.getByTestId("hsd-download-retry"));
    expect(await screen.findByText("Welcome to Namehold")).toBeInTheDocument();
    expect(attempt).toBe(2);
  });

  it("a declined download saves nothing and says nothing", async () => {
    withBundleOffer(() => Promise.reject("Confirmation declined"));
    render(<Onboarding />, { wrapper: wrapper() });
    await screen.findAllByTestId("hsd-download-note");
    fireEvent.click(screen.getByTestId("select-spv-button"));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("install_bundled_hsd", undefined));
    await new Promise((r) => setTimeout(r, 20));
    expect(savedSettings()).toHaveLength(0);
    expect(screen.queryByTestId("hsd-download-failed")).toBeNull();
    expect(screen.getByTestId("select-spv-button")).toBeEnabled();
  });

  it("Cancel stops the download, keeps the choice open and says nothing was kept", async () => {
    let reject: (e: unknown) => void = () => {};
    withBundleOffer(() => new Promise((_, r) => (reject = r)));
    render(<Onboarding />, { wrapper: wrapper() });
    await screen.findAllByTestId("hsd-download-note");
    fireEvent.click(screen.getByTestId("select-spv-button"));
    await waitFor(() => expect(progressHandler).not.toBeNull());
    act(() => progressHandler!({ payload: { received: 1_000_000, total: BUNDLE.size } }));
    fireEvent.click(await screen.findByTestId("hsd-download-cancel"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("cancel_bundled_hsd_download", undefined),
    );
    // The backend ends a cancelled download as a declined one.
    await act(async () => reject("Confirmation declined"));
    expect(await screen.findByTestId("hsd-download-cancelled")).toHaveTextContent(
      "Nothing was kept",
    );
    expect(savedSettings()).toHaveLength(0);
    expect(screen.getByTestId("select-spv-button")).toBeEnabled();
  });

  it("someone who installs hsd themselves saves a node choice without the download", async () => {
    withBundleOffer(() => Promise.reject("must not be called"));
    render(<Onboarding />, { wrapper: wrapper() });
    fireEvent.click(await screen.findByTestId("own-hsd-spv-button"));
    await waitFor(() => expect(savedSettings()).toHaveLength(1));
    expect(invokeMock).not.toHaveBeenCalledWith("install_bundled_hsd", undefined);
  });
});
