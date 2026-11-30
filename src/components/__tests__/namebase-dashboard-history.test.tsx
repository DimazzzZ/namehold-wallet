import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import type { ReactNode } from "react";

// The Namebase Dashboard's two history tables: domain transfers (searchable,
// paged) and HNS withdrawals (paged, HNS only).

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));

import { NamebaseDashboard } from "../NamebaseDashboard";

const WALLET = "hs1q7atmw033dxvpuzz0cjwzuqx4dpm3qee496vz74";
const OTHER = "hs1qd42hrldu5yqee58se4uj6xctm7nk28r70e84vx";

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

function transfer(i: number, extra: Record<string, unknown> = {}) {
  return {
    id: `t${i}`,
    domain: `name${String(i).padStart(2, "0")}`,
    destination_address: OTHER,
    status: "finalize_completed",
    status_note: null,
    created_at: "2026-11-01T00:00:00Z",
    updated_at: "2026-11-02T00:00:00Z",
    ...extra,
  };
}

function withdrawal(i: number, extra: Record<string, unknown> = {}) {
  return {
    id: `w${i}`,
    currency: "HNS",
    amount: String(i + 1),
    destination_address: OTHER,
    status: "completed",
    status_note: null,
    created_at: "2026-11-01T00:00:00Z",
    ...extra,
  };
}

type Handler = () => Promise<unknown>;
let overrides: Record<string, Handler> = {};

function routeInvoke(cmd: string) {
  if (overrides[cmd]) return overrides[cmd]();
  switch (cmd) {
    case "list_wallet_profiles":
      return Promise.resolve([profile]);
    case "get_namebase_status":
      return Promise.resolve({
        connected: true,
        has_cookie: true,
        account: { balance: { hns: 10, btc: 0 }, has2fa: false, withdrawalFeeHns: 1 },
      });
    case "fetch_namebase_domains":
      return Promise.resolve({ domains: [] });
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

/** The card that holds a history table, found by its heading. */
function card(heading: RegExp) {
  return screen.getByText(heading).closest("div.bg-white") as HTMLElement;
}

beforeEach(() => {
  overrides = {};
  invokeMock.mockReset();
  invokeMock.mockImplementation(routeInvoke);
});

describe("NamebaseDashboard — recent domain transfers", () => {
  it("shows Loading… until Namebase answers, then the empty state", async () => {
    let resolve!: (v: unknown) => void;
    overrides.fetch_namebase_domain_withdrawals = () => new Promise((res) => (resolve = res));
    renderDashboard();

    expect(await screen.findByText("Loading…")).toBeInTheDocument();
    resolve([]);
    expect(await screen.findByText("No transfers yet")).toBeInTheDocument();
  });

  it("pages twelve transfers ten at a time", async () => {
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve(Array.from({ length: 12 }, (_, i) => transfer(i)));
    renderDashboard();

    await screen.findByText("Recent activity (12)");
    const recent = card(/^Recent activity/);
    expect(within(recent).getByText("Rows 1–10 of 12")).toBeInTheDocument();
    expect(within(recent).getByText(".name00")).toBeInTheDocument();
    expect(within(recent).getByRole("button", { name: "← Prev" })).toBeDisabled();

    fireEvent.click(within(recent).getByRole("button", { name: "Next →" }));
    expect(within(recent).getByText("Rows 11–12 of 12")).toBeInTheDocument();
    expect(within(recent).getByText("Page 2 of 2")).toBeInTheDocument();
    expect(within(recent).getByText(".name11")).toBeInTheDocument();
    expect(within(recent).queryByText(".name00")).toBeNull();
    expect(within(recent).getByRole("button", { name: "Next →" })).toBeDisabled();

    fireEvent.click(within(recent).getByRole("button", { name: "← Prev" }));
    expect(within(recent).getByText("Rows 1–10 of 12")).toBeInTheDocument();
  });

  it("searches by name or address, back to page one, and says when nothing matches", async () => {
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve([
        ...Array.from({ length: 11 }, (_, i) => transfer(i)),
        transfer(20, { domain: "mine", destination_address: WALLET }),
      ]);
    renderDashboard();

    await screen.findByText("Recent activity (12)");
    const recent = card(/^Recent activity/);
    fireEvent.click(within(recent).getByRole("button", { name: "Next →" }));
    const search = screen.getByTestId("namebase-recent-activity-search");

    fireEvent.change(search, { target: { value: "MINE" } });
    expect(within(recent).getByText(".mine")).toBeInTheDocument();
    expect(within(recent).getByText("(your wallet)")).toBeInTheDocument();
    expect(within(recent).queryByText(/^Rows /)).toBeNull();

    fireEvent.change(search, { target: { value: WALLET.slice(0, 12) } });
    expect(within(recent).getByText(".mine")).toBeInTheDocument();
    expect(within(recent).queryByText(".name00")).toBeNull();

    fireEvent.change(search, { target: { value: "nothing-like-this" } });
    expect(within(recent).getByText("No transfers match your search.")).toBeInTheDocument();

    fireEvent.change(search, { target: { value: "  " } });
    expect(within(recent).getByText("Rows 1–10 of 12")).toBeInTheDocument();
  });

  it("falls back to the creation date, then a dash, and keys rows without an id", async () => {
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve({
        withdrawals: [
          transfer(1, { id: undefined, updated_at: "", created_at: "2026-11-05T00:00:00Z" }),
          transfer(2, { updated_at: "", created_at: "" }),
        ],
      });
    renderDashboard();

    await screen.findByText("Recent activity (2)");
    const recent = card(/^Recent activity/);
    const rows = within(recent).getAllByRole("row");
    expect(within(rows[1]!).getByText(/November 5, 2026/)).toBeInTheDocument();
    expect(within(rows[2]!).getByText("—")).toBeInTheDocument();
  });
});

describe("NamebaseDashboard — HNS withdrawals", () => {
  it("lists only HNS withdrawals and pages them ten at a time", async () => {
    overrides.fetch_namebase_withdrawals = () =>
      Promise.resolve([
        ...Array.from({ length: 11 }, (_, i) => withdrawal(i)),
        withdrawal(50, { currency: "BTC" }),
        withdrawal(51, { currency: undefined }),
      ]);
    renderDashboard();

    await screen.findByText("HNS withdrawals (11)");
    const box = card(/^HNS withdrawals/);
    expect(within(box).getByText("Rows 1–10 of 11")).toBeInTheDocument();
    fireEvent.click(within(box).getByRole("button", { name: "Next →" }));
    expect(within(box).getByText("Rows 11–11 of 11")).toBeInTheDocument();
    expect(within(box).getAllByRole("row")).toHaveLength(2);
  });

  it("marks the wallet's own address, a missing date and an unreadable amount", async () => {
    overrides.fetch_namebase_withdrawals = () =>
      Promise.resolve({
        withdrawals: [
          withdrawal(1, { destination_address: WALLET }),
          withdrawal(2, { amount: "not-a-number", created_at: "" }),
        ],
      });
    renderDashboard();

    await screen.findByText("HNS withdrawals (2)");
    const box = card(/^HNS withdrawals/);
    const rows = within(box).getAllByRole("row");
    expect(within(rows[1]!).getByText("(your wallet)")).toBeInTheDocument();
    expect(within(rows[2]!).queryByText("(your wallet)")).toBeNull();
    expect(within(rows[2]!).getByText("—")).toBeInTheDocument();
    expect(within(rows[2]!).getByText(/^0(\.0+)? HNS$/)).toBeInTheDocument();
    expect(within(box).queryByText(/^Rows /)).toBeNull();
  });
});

describe("NamebaseDashboard — history without a destination address", () => {
  it("shows a dash instead of crashing when Namebase sends no address", async () => {
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve([transfer(1, { destination_address: null })]);
    overrides.fetch_namebase_withdrawals = () =>
      Promise.resolve([withdrawal(1, { destination_address: null })]);
    renderDashboard();

    await screen.findByText("Recent activity (1)");
    await screen.findByText("HNS withdrawals (1)");
    const transferRow = within(card(/^Recent activity/)).getAllByRole("row")[1]!;
    expect(within(transferRow).getByText(".name01")).toBeInTheDocument();
    expect(within(transferRow).getByText("—")).toBeInTheDocument();
    const withdrawalRow = within(card(/^HNS withdrawals/)).getAllByRole("row")[1]!;
    expect(within(withdrawalRow).getByText("—")).toBeInTheDocument();
    expect(screen.queryByText("(your wallet)")).toBeNull();
  });
});

describe("NamebaseDashboard — history without a wallet", () => {
  it("never marks an address as the wallet's when no profile is active", async () => {
    overrides.list_wallet_profiles = () => Promise.resolve([]);
    overrides.fetch_namebase_domain_withdrawals = () =>
      Promise.resolve([transfer(1, { destination_address: WALLET })]);
    overrides.fetch_namebase_withdrawals = () =>
      Promise.resolve([withdrawal(1, { destination_address: WALLET })]);
    renderDashboard();

    await screen.findByText("Recent activity (1)");
    await screen.findByText("HNS withdrawals (1)");
    await waitFor(() => expect(screen.queryByText("(your wallet)")).toBeNull());
  });
});
