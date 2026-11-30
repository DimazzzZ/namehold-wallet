import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import type { ReactNode } from "react";

// NamebaseDashboard paths the transfer/renewal suites leave alone: the shut-down
// notice, account actions (import, logout), selection and bulk transfer,
// failures of every write, and the expiry panel's colour and auto-renew cells.

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));
const openExternalMock = vi.hoisted(() => vi.fn());
vi.mock("../../lib/openExternal", () => ({ openExternal: openExternalMock }));

import { NamebaseDashboard } from "../NamebaseDashboard";
import { useUiStore } from "../../stores/ui";

const WALLET = "hs1q7atmw033dxvpuzz0cjwzuqx4dpm3qee496vz74";
const THIRD_PARTY = "hs1qd42hrldu5yqee58se4uj6xctm7nk28r70e84vx";

const profile = {
  id: "p1",
  label: "Primary",
  kind: "mnemonic_hot",
  network: "mainnet",
  accountXpub: "xpubFAKE",
  accountIndex: 0,
  receiveDepth: 20,
  changeDepth: 20,
  receiveAddress: WALLET,
  lastSyncedHeight: 10,
  lastSyncedAt: null,
  watchOnly: false,
  hasPassphrase: false,
  active: true,
};

function domain(name: string, extra: Record<string, unknown> = {}) {
  return {
    name,
    owner_id: "o1",
    owned_since: "2024-01-01",
    auto_renew_active: false,
    status: "active",
    ...extra,
  };
}

const connectedStatus = {
  connected: true,
  has_cookie: true,
  account: {
    balance: { hns: 100, btc: 0 },
    has2fa: false,
    withdrawalFeeHns: 1,
    minimums: { hns: 1 },
  },
};

type Handler = (args?: Record<string, unknown>) => Promise<unknown>;
let overrides: Record<string, Handler> = {};

function routeInvoke(cmd: string, args?: Record<string, unknown>) {
  if (overrides[cmd]) return overrides[cmd](args);
  switch (cmd) {
    case "list_wallet_profiles":
      return Promise.resolve([profile]);
    case "get_namebase_status":
      return Promise.resolve(connectedStatus);
    case "fetch_namebase_domains":
      return Promise.resolve({ domains: [domain("alpha"), domain("beta")] });
    case "fetch_namebase_staked":
      return Promise.resolve({ stakedDomains: [] });
    default:
      return Promise.resolve(null);
  }
}

function renderDashboard() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter>{children}</MemoryRouter>
    </QueryClientProvider>
  );
  return render(<NamebaseDashboard />, { wrapper });
}

function lastToast() {
  const q = useUiStore.getState().toastQueue;
  return q[q.length - 1];
}

function calls(cmd: string) {
  return invokeMock.mock.calls.filter((c) => c[0] === cmd);
}

const initialUi = useUiStore.getState();

beforeEach(() => {
  overrides = {};
  invokeMock.mockReset();
  invokeMock.mockImplementation(routeInvoke);
  openExternalMock.mockReset();
  useUiStore.setState(initialUi, true);
});

describe("NamebaseDashboard — legacy platform shut down", () => {
  it("shows the shut-down notice and opens Namebase's sunset guide", async () => {
    overrides.get_namebase_status = () => Promise.resolve({ connected: false, has_cookie: false });
    renderDashboard();

    expect(await screen.findByTestId("namebase-shut-down")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Logout" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /sunset guide/i }));
    expect(openExternalMock).toHaveBeenCalledWith(
      "https://www.namebase.io/blog?post=namebase-sunset-guide",
    );
  });
});

describe("NamebaseDashboard — account actions", () => {
  it("imports all TLDs and reports the counts", async () => {
    overrides.import_from_namebase = () => Promise.resolve({ imported: 3, staked_count: 1 });
    renderDashboard();

    fireEvent.click(await screen.findByRole("button", { name: "Import All TLDs" }));
    await waitFor(() => expect(lastToast()?.message).toBe("Imported 3 TLDs (1 staked)"));
    expect(lastToast()?.type).toBe("success");
    expect(screen.getByRole("button", { name: "Import All TLDs" })).toBeEnabled();
  });

  it("shows Importing... while the import runs and reports a failure", async () => {
    let reject!: (e: unknown) => void;
    overrides.import_from_namebase = () => new Promise((_, rej) => (reject = rej));
    renderDashboard();

    fireEvent.click(await screen.findByRole("button", { name: "Import All TLDs" }));
    expect(await screen.findByRole("button", { name: "Importing..." })).toBeDisabled();
    reject("namebase unreachable");
    await waitFor(() => expect(lastToast()?.type).toBe("error"));
    expect(await screen.findByRole("button", { name: "Import All TLDs" })).toBeEnabled();
  });

  it("logs out of Namebase", async () => {
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: "Logout" }));
    await waitFor(() => expect(lastToast()?.message).toBe("Disconnected from Namebase"));
    expect(calls("disconnect_namebase")).toHaveLength(1);
  });

  it("reports a failed logout", async () => {
    overrides.disconnect_namebase = () => Promise.reject("session gone");
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: "Logout" }));
    await waitFor(() => expect(lastToast()?.type).toBe("error"));
  });
});

describe("NamebaseDashboard — balances", () => {
  it("shows dashes without a balance and refuses a withdrawal", async () => {
    overrides.get_namebase_status = () =>
      Promise.resolve({ connected: true, has_cookie: true, account: { has2fa: false } });
    renderDashboard();

    await screen.findByText("Not enough balance to withdraw.");
    expect(screen.getAllByText("—").length).toBeGreaterThanOrEqual(2);
    expect(screen.getByRole("button", { name: "Withdraw HNS" })).toBeDisabled();
  });
});

describe("NamebaseDashboard — domain tables", () => {
  it("marks a staked domain, an unlocked staked one, and a domain with a live transfer", async () => {
    overrides.fetch_namebase_domains = () =>
      Promise.resolve({
        domains: [domain("alpha"), domain("beta", { auto_renew_active: true }), domain("gamma")],
      });
    overrides.fetch_namebase_staked = () =>
      Promise.resolve({
        stakedDomains: [
          domain("alpha", { status: "staked", withdrawable: true, auto_renew_active: false }),
        ],
      });
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve([
        {
          id: "w1",
          domain: "gamma",
          destination_address: WALLET,
          status: "transfer_pending",
          status_note: null,
          created_at: "2026-11-01T00:00:00Z",
          updated_at: "2026-11-02T00:00:00Z",
        },
      ]);
    renderDashboard();

    const stakedTable = (await screen.findByText(/^Staked Domains \(/)).parentElement!;
    expect(within(stakedTable).getByText("staked")).toBeInTheDocument();
    expect(within(stakedTable).getByText("Yes")).toBeInTheDocument();
    expect(within(stakedTable).getByText("No")).toBeInTheDocument();

    const yours = (await screen.findByText(/^Your Domains \(/)).parentElement!;
    const rows = within(yours).getAllByRole("row");
    expect(within(rows[1]!).getByText("Staked")).toBeInTheDocument();
    expect(within(rows[2]!).getByText("active")).toBeInTheDocument();
    expect(within(rows[3]!).getByText("Transfer Pending")).toBeInTheDocument();
    expect(within(rows[3]!).queryByRole("button", { name: "Transfer" })).toBeNull();
  });
});

describe("NamebaseDashboard — expiring soon", () => {
  const inDays = (n: number) => new Date(Date.now() + n * 86_400_000 + 3_600_000).toISOString();

  it("colours each expiry by urgency and shows auto-renew on, off and unknown", async () => {
    overrides.fetch_namebase_domains = () =>
      Promise.resolve({
        domains: [domain("alpha", { auto_renew_active: true }), domain("beta")],
      });
    overrides.fetch_namebase_renewals = () =>
      Promise.resolve({
        expiring: [
          { domain: "alpha", expire_block: 1, estimated_date: inDays(-2) },
          { domain: "beta", expire_block: 2, estimated_date: inDays(45) },
          { domain: "gamma", expire_block: 3, estimated_date: inDays(200) },
          { domain: "delta", expire_block: 4, estimated_date: "zzz-not-a-date" },
        ],
      });
    renderDashboard();

    const panel = await screen.findByTestId("namebase-expiring");
    const rowOf = (name: string) => within(panel).getByText(`.${name}`).closest("tr")!;
    await waitFor(() => expect(within(panel).getAllByRole("row")).toHaveLength(5));

    const alpha = rowOf("alpha");
    expect(alpha.children[1]).toHaveClass("text-red-600");
    expect(within(alpha).getByText(/\(now\)/)).toBeInTheDocument();
    expect(within(alpha).getByText("On")).toBeInTheDocument();

    const beta = rowOf("beta");
    expect(beta.children[1]).toHaveClass("text-yellow-600");
    expect(within(beta).getByText("Off")).toBeInTheDocument();

    const gamma = rowOf("gamma");
    expect(gamma.children[1]).toHaveClass("text-green-600");
    expect(within(gamma).getByText(/\(\d+d\)/)).toBeInTheDocument();
    expect(within(gamma).getByText("—")).toBeInTheDocument();

    const delta = rowOf("delta");
    expect(delta.children[1]).toHaveClass("text-gray-400");
    expect(within(delta).queryByText(/\(/)).toBeNull();
  });
});

describe("NamebaseDashboard — selection and bulk transfer", () => {
  async function selectBoth() {
    renderDashboard();
    const yours = (await screen.findByText(/^Your Domains \(/)).parentElement!;
    const [all, first, second] = within(yours).getAllByRole("checkbox");
    return { all: all!, first: first!, second: second! };
  }

  it("selects one, all, and none, and Clear empties the selection", async () => {
    const { all, first } = await selectBoth();

    fireEvent.click(first);
    expect(await screen.findByText("1 selected")).toBeInTheDocument();
    fireEvent.click(first);
    expect(screen.queryByText(/selected$/)).toBeNull();

    fireEvent.click(all);
    expect(screen.getByText("2 selected")).toBeInTheDocument();
    expect(all).toBeChecked();
    fireEvent.click(all);
    expect(screen.queryByText(/selected$/)).toBeNull();

    fireEvent.click(all);
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(screen.queryByText(/selected$/)).toBeNull();
  });

  it("transfers every selected domain to the wallet and clears the selection", async () => {
    const { all } = await selectBoth();
    fireEvent.click(all);
    fireEvent.click(screen.getByRole("button", { name: "Transfer Selected" }));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(".alpha, .beta")).toBeInTheDocument();
    expect((within(dialog).getByPlaceholderText(/hs1/) as HTMLInputElement).value).toBe(WALLET);

    fireEvent.click(within(dialog).getByRole("button", { name: "Transfer 2 Domains" }));
    await waitFor(() => expect(lastToast()?.message).toBe("Transferred 2 domains"));
    expect(lastToast()?.type).toBe("success");
    expect(calls("namebase_transfer_domain").map((c) => c[1])).toEqual([
      { name: "alpha", address: WALLET },
      { name: "beta", address: WALLET },
    ]);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.queryByText(/selected$/)).toBeNull();
  });

  it("counts failed transfers and reports them as an error", async () => {
    overrides.namebase_transfer_domain = (args) =>
      args?.name === "beta" ? Promise.reject("locked") : Promise.resolve();
    const { all } = await selectBoth();
    fireEvent.click(all);
    fireEvent.click(screen.getByRole("button", { name: "Transfer Selected" }));
    const dialog = await screen.findByRole("dialog");

    fireEvent.click(within(dialog).getByRole("button", { name: "Transfer 2 Domains" }));
    await waitFor(() => expect(lastToast()?.message).toBe("Transferred 1 domains, 1 failed"));
    expect(lastToast()?.type).toBe("error");
  });

  it("warns on a third-party destination, restores the wallet, and cancels", async () => {
    const { first } = await selectBoth();
    fireEvent.click(first);
    fireEvent.click(screen.getByRole("button", { name: "Transfer Selected" }));
    const dialog = await screen.findByRole("dialog");
    const input = within(dialog).getByPlaceholderText(/hs1/) as HTMLInputElement;

    fireEvent.change(input, { target: { value: "" } });
    expect(within(dialog).getByRole("button", { name: "Transfer 1 Domains" })).toBeDisabled();

    fireEvent.change(input, { target: { value: THIRD_PARTY } });
    expect(within(dialog).getByText(/outside this wallet/i)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Use my wallet" }));
    expect(input.value).toBe(WALLET);

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls("namebase_transfer_domain")).toHaveLength(0);
    expect(screen.getByText("1 selected")).toBeInTheDocument();
  });

  it("closes the bulk dialog on Escape", async () => {
    const { first } = await selectBoth();
    fireEvent.click(first);
    fireEvent.click(screen.getByRole("button", { name: "Transfer Selected" }));
    await screen.findByRole("dialog");
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});

describe("NamebaseDashboard — single transfer", () => {
  async function openTransfer() {
    renderDashboard();
    await screen.findByText(/^Your Domains \(/);
    fireEvent.click(screen.getAllByRole("button", { name: /^Transfer$/ })[0]!);
    return screen.findByRole("dialog");
  }

  it("reports a failed transfer and keeps the dialog open", async () => {
    overrides.namebase_transfer_domain = () => Promise.reject("name is locked");
    const dialog = await openTransfer();
    fireEvent.click(within(dialog).getByRole("button", { name: "Confirm Transfer" }));
    await waitFor(() => expect(lastToast()?.type).toBe("error"));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Confirm Transfer" })).toBeEnabled();
  });

  it("restores the wallet with Use my wallet and closes on Escape", async () => {
    const dialog = await openTransfer();
    const input = within(dialog).getByPlaceholderText(/hs1/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: THIRD_PARTY } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Use my wallet" }));
    expect(input.value).toBe(WALLET);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});

describe("NamebaseDashboard — withdraw HNS", () => {
  async function openWithdraw() {
    renderDashboard();
    const btn = await screen.findByRole("button", { name: "Withdraw HNS" });
    await waitFor(() => expect(btn).toBeEnabled());
    fireEvent.click(btn);
    return screen.findByRole("dialog");
  }

  it("shows Requesting… while the withdrawal is in flight and reports a failure", async () => {
    let reject!: (e: unknown) => void;
    overrides.namebase_withdraw_hns = () => new Promise((_, rej) => (reject = rej));
    const dialog = await openWithdraw();
    fireEvent.change(within(dialog).getByPlaceholderText("0.0"), { target: { value: "5" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Withdraw" }));

    expect(await within(dialog).findByRole("button", { name: "Requesting…" })).toBeDisabled();
    reject("2fa required");
    await waitFor(() => expect(lastToast()?.type).toBe("error"));
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("restores the wallet with Use my wallet and Cancel closes without withdrawing", async () => {
    const dialog = await openWithdraw();
    const input = within(dialog).getByPlaceholderText(/hs1/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: THIRD_PARTY } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Use my wallet" }));
    expect(input.value).toBe(WALLET);

    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls("namebase_withdraw_hns")).toHaveLength(0);
  });

  it("closes on Escape", async () => {
    await openWithdraw();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});
