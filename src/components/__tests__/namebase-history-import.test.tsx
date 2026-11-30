import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, waitFor, fireEvent } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";

// The "Account history (imported)" card: imported Namebase events, kept apart
// from on-chain data, with CSV upload, live fetch, clear and a filtered table.

const invokeMock = vi.hoisted(() => vi.fn());
const openMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: (...a: unknown[]) => openMock(...a) }));

import { NamebaseHistoryImport } from "../NamebaseHistoryImport";
import { useUiStore } from "../../stores/ui";

const summary = {
  eventCount: 3,
  nameCount: 2,
  totalFeeDoos: 2_500_000,
  totalUsdCents: 123_45,
  earliest: "2024-01-02T00:00:00Z",
  latest: "2026-06-01T00:00:00Z",
};

function row(id: number, over: Record<string, unknown> = {}) {
  return {
    id,
    createdAt: "2025-03-04T00:00:00Z",
    type: "bid",
    family: "auctions",
    verb: "bid",
    name: "alpha",
    feeDoos: 1_000_000,
    bidDoos: 5_000_000,
    stakeDoos: 6_000_000,
    usdCents: 1999,
    hnsDoos: null,
    auctionId: null,
    bidId: null,
    saleId: null,
    dataJson: "{}",
    importedAt: "2026-07-01T00:00:00Z",
    ...over,
  };
}

interface Routes {
  connected?: boolean;
  summary?: unknown;
  rows?: unknown[];
  [cmd: string]: unknown;
}

function route(opts: Routes = {}) {
  invokeMock.mockImplementation((cmd: string, args?: unknown) => {
    const custom = opts[cmd];
    if (typeof custom === "function") return (custom as (a: unknown) => unknown)(args);
    switch (cmd) {
      case "get_namebase_status":
        return Promise.resolve({ connected: opts.connected ?? false, has_cookie: false });
      case "get_namebase_history_summary":
        return Promise.resolve(opts.summary === undefined ? summary : opts.summary);
      case "get_namebase_history":
        return Promise.resolve(opts.rows ?? []);
      default:
        return Promise.resolve(null);
    }
  });
}

function renderCard() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
  return render(<NamebaseHistoryImport />, { wrapper });
}

function lastToast() {
  const q = useUiStore.getState().toastQueue;
  return q[q.length - 1];
}

const initialUi = useUiStore.getState();

describe("NamebaseHistoryImport", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    openMock.mockReset();
    useUiStore.setState(initialUi, true);
  });
  afterEach(() => vi.restoreAllMocks());

  it("shows the empty state when nothing is imported", async () => {
    route({ summary: null });
    renderCard();
    expect(await screen.findByText("No history imported yet")).toBeInTheDocument();
    expect(screen.getByText("Imported — not on-chain data")).toBeInTheDocument();
  });

  it("disables the live fetch while Namebase is not connected", async () => {
    route({ summary: null });
    renderCard();
    await screen.findByText("No history imported yet");
    expect(screen.getByRole("button", { name: "Fetch from Namebase" })).toBeDisabled();
  });

  it("shows the summary stats once history is imported", async () => {
    route();
    renderCard();
    expect(await screen.findByText("Events")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByText("$123.45")).toBeInTheDocument();
    expect(screen.getByText(/→/)).toBeInTheDocument();
  });

  it("shows a dash for the date range when the bounds are missing", async () => {
    route({ summary: { ...summary, earliest: null, latest: null } });
    renderCard();
    await screen.findByText("Date range");
    expect(screen.getByText("—")).toBeInTheDocument();
  });

  describe("upload CSV", () => {
    it("does nothing when the picker is cancelled", async () => {
      route();
      openMock.mockResolvedValue(null);
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: /Upload CSV/ }));
      await waitFor(() => expect(openMock).toHaveBeenCalled());
      expect(invokeMock).not.toHaveBeenCalledWith(
        "import_namebase_history_from_file",
        expect.anything(),
      );
      expect(useUiStore.getState().toastQueue).toHaveLength(0);
    });

    it("imports the picked file and reports the counts", async () => {
      route({
        import_namebase_history_from_file: () =>
          Promise.resolve({ inserted: 4, updated: 1, total: 9 }),
      });
      openMock.mockResolvedValue("/tmp/history.csv");
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: /Upload CSV/ }));
      await waitFor(() =>
        expect(lastToast()?.message).toBe("Imported 4 new + 1 updated (9 total)"),
      );
      expect(lastToast()?.type).toBe("success");
      expect(invokeMock).toHaveBeenCalledWith("import_namebase_history_from_file", {
        path: "/tmp/history.csv",
      });
      expect(openMock).toHaveBeenCalledWith({
        multiple: false,
        filters: [{ name: "CSV", extensions: ["csv"] }],
      });
    });

    it("reports a failed import", async () => {
      route({
        import_namebase_history_from_file: () => Promise.reject("bad csv header"),
      });
      openMock.mockResolvedValue("/tmp/history.csv");
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: /Upload CSV/ }));
      await waitFor(() => expect(lastToast()?.message).toMatch(/^Import failed: .*bad csv header/));
      expect(lastToast()?.type).toBe("error");
    });

    it("shows the pending label while importing", async () => {
      let resolve!: (v: unknown) => void;
      route({
        import_namebase_history_from_file: () => new Promise((r) => (resolve = r)),
      });
      openMock.mockResolvedValue("/tmp/history.csv");
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: /Upload CSV/ }));
      expect(await screen.findByRole("button", { name: /Importing…/ })).toBeDisabled();
      resolve({ inserted: 0, updated: 0, total: 0 });
      expect(await screen.findByRole("button", { name: /Upload CSV/ })).toBeEnabled();
    });
  });

  describe("fetch from Namebase", () => {
    it("fetches live history and reports the counts", async () => {
      route({
        connected: true,
        import_namebase_history_live: () => Promise.resolve({ inserted: 2, updated: 0, total: 5 }),
      });
      renderCard();
      const btn = await screen.findByRole("button", { name: "Fetch from Namebase" });
      await waitFor(() => expect(btn).toBeEnabled());
      fireEvent.click(btn);
      await waitFor(() => expect(lastToast()?.message).toBe("Fetched 2 new + 0 updated (5 total)"));
      expect(lastToast()?.type).toBe("success");
    });

    it("turns a rate-limit refusal into a retry hint", async () => {
      route({
        connected: true,
        import_namebase_history_live: () =>
          Promise.reject("Namebase rate limit exceeded (retry after 42s)"),
      });
      renderCard();
      const btn = await screen.findByRole("button", { name: "Fetch from Namebase" });
      await waitFor(() => expect(btn).toBeEnabled());
      fireEvent.click(btn);
      await waitFor(() =>
        expect(lastToast()?.message).toBe(
          "Namebase is rate-limiting exports — try again in ~42 seconds.",
        ),
      );
      expect(lastToast()?.type).toBe("info");
    });

    it("reports any other fetch failure", async () => {
      route({
        connected: true,
        import_namebase_history_live: () => Promise.reject("session expired"),
      });
      renderCard();
      const btn = await screen.findByRole("button", { name: "Fetch from Namebase" });
      await waitFor(() => expect(btn).toBeEnabled());
      fireEvent.click(btn);
      await waitFor(() => expect(lastToast()?.message).toMatch(/^Fetch failed: /));
      expect(lastToast()?.type).toBe("error");
    });

    it("shows the pending label while fetching", async () => {
      let resolve!: (v: unknown) => void;
      route({
        connected: true,
        import_namebase_history_live: () => new Promise((r) => (resolve = r)),
      });
      renderCard();
      const btn = await screen.findByRole("button", { name: "Fetch from Namebase" });
      await waitFor(() => expect(btn).toBeEnabled());
      fireEvent.click(btn);
      expect(await screen.findByRole("button", { name: "Fetching…" })).toBeDisabled();
      resolve({ inserted: 0, updated: 0, total: 0 });
      expect(await screen.findByRole("button", { name: "Fetch from Namebase" })).toBeEnabled();
    });
  });

  describe("clear imported history", () => {
    it("keeps the data when the user declines", async () => {
      route();
      vi.spyOn(window, "confirm").mockReturnValue(false);
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Clear imported history" }));
      expect(invokeMock).not.toHaveBeenCalledWith("clear_namebase_history", undefined);
      expect(useUiStore.getState().toastQueue).toHaveLength(0);
    });

    it("clears and reports the removed rows", async () => {
      route({ clear_namebase_history: () => Promise.resolve(7) });
      vi.spyOn(window, "confirm").mockReturnValue(true);
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Clear imported history" }));
      await waitFor(() => expect(lastToast()?.message).toBe("Cleared 7 imported rows"));
      expect(lastToast()?.type).toBe("success");
    });

    it("reports a failed clear", async () => {
      route({ clear_namebase_history: () => Promise.reject("db locked") });
      vi.spyOn(window, "confirm").mockReturnValue(true);
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Clear imported history" }));
      await waitFor(() => expect(lastToast()?.message).toMatch(/^Clear failed: /));
      expect(lastToast()?.type).toBe("error");
    });

    it("shows the pending label while clearing", async () => {
      let resolve!: (v: unknown) => void;
      route({ clear_namebase_history: () => new Promise((r) => (resolve = r)) });
      vi.spyOn(window, "confirm").mockReturnValue(true);
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Clear imported history" }));
      expect(await screen.findByRole("button", { name: "Clearing…" })).toBeDisabled();
      resolve(0);
      expect(await screen.findByRole("button", { name: "Clear imported history" })).toBeEnabled();
    });
  });

  describe("details table", () => {
    it("lists rows with amounts and dashes for missing values", async () => {
      route({
        rows: [
          row(1),
          row(2, {
            name: null,
            family: "wallet",
            verb: "deposit",
            feeDoos: null,
            bidDoos: null,
            stakeDoos: null,
            usdCents: null,
          }),
        ],
      });
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Show details" }));
      expect(await screen.findByText(".alpha")).toBeInTheDocument();
      expect(screen.getByText("$19.99")).toBeInTheDocument();
      expect(screen.getByText("deposit")).toBeInTheDocument();
      expect(screen.getByText("2 rows")).toBeInTheDocument();
      // name, bid, stake, fee and USD of the second row, plus none elsewhere
      expect(screen.getAllByText("—")).toHaveLength(5);
      expect(screen.queryByText(/Showing first 500/)).not.toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Hide details" }));
      expect(screen.queryByText(".alpha")).not.toBeInTheDocument();
    });

    it("does not load any rows while the table is closed", async () => {
      route();
      renderCard();
      await screen.findByRole("button", { name: "Show details" });
      // The summary read has gone out by now; the rows read must not have.
      const commands = invokeMock.mock.calls.map((c) => c[0]);
      expect(commands).toContain("get_namebase_history_summary");
      expect(commands).not.toContain("get_namebase_history");
    });

    it("passes the name and family filters to the backend", async () => {
      route({ rows: [row(1)] });
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Show details" }));
      await screen.findByText(".alpha");
      expect(invokeMock).toHaveBeenCalledWith("get_namebase_history", {
        name: undefined,
        family: undefined,
        search: undefined,
      });

      fireEvent.change(screen.getByPlaceholderText("Filter by name…"), {
        target: { value: "alp" },
      });
      fireEvent.change(screen.getByRole("combobox"), { target: { value: "marketplace" } });
      await waitFor(() =>
        expect(invokeMock).toHaveBeenCalledWith("get_namebase_history", {
          name: undefined,
          family: "marketplace",
          search: "alp",
        }),
      );
    });

    it("caps the table at 500 rows and says so", async () => {
      const many = Array.from({ length: 501 }, (_, i) => row(i + 1, { name: `n${i}` }));
      route({ rows: many });
      renderCard();
      fireEvent.click(await screen.findByRole("button", { name: "Show details" }));
      expect(
        await screen.findByText("Showing first 500 of 501 matching rows."),
      ).toBeInTheDocument();
      expect(screen.getByText(".n499")).toBeInTheDocument();
      expect(screen.queryByText(".n500")).not.toBeInTheDocument();
    });
  });
});
