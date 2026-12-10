/**
 * Settings — explorer base URL: config + validation + factory usage
 * (Task 11 / S1).
 *
 * The backend already builds explorer requests as `${explorer_api_url}/api/...`
 * (see `providers::explorer_client_from_settings`), so a value without an
 * `http(s)://` scheme would silently break every explorer call. This covers
 * the one bit of non-trivial UI logic here: client-side validation blocking
 * Save on a malformed URL, and a normal save persisting a normalized value.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { screen, waitFor, fireEvent } from "@testing-library/react";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
  readText: vi.fn().mockResolvedValue(""),
}));
vi.mock("@tauri-apps/plugin-notification", () => ({
  isPermissionGranted: vi.fn().mockResolvedValue(false),
  requestPermission: vi.fn().mockResolvedValue("default"),
}));
vi.mock("@tauri-apps/plugin-autostart", () => ({
  enable: vi.fn().mockResolvedValue(undefined),
  disable: vi.fn().mockResolvedValue(undefined),
  isEnabled: vi.fn().mockResolvedValue(false),
}));

import { validateExplorerUrl } from "../Settings";
import { loadSettings } from "../../test/fixtures/settings";
import { renderSettings } from "../../test/fixtures/renderSettings";
import { routeSettingsCommand } from "../../test/fixtures/settingsRoute";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation(routeSettingsCommand);
  loadSettings();
});

describe("validateExplorerUrl (unit)", () => {
  it("accepts empty (falls back to the backend default)", () => {
    expect(validateExplorerUrl("")).toBeNull();
    expect(validateExplorerUrl("   ")).toBeNull();
  });

  it("accepts http:// and https:// URLs", () => {
    expect(validateExplorerUrl("https://api.hnsfans.com")).toBeNull();
    expect(validateExplorerUrl("http://127.0.0.1:8080")).toBeNull();
  });

  it("rejects a URL without a scheme", () => {
    expect(validateExplorerUrl("api.hnsfans.com")).toMatch(/http/i);
  });

  it("rejects a non-http(s) scheme", () => {
    expect(validateExplorerUrl("ftp://api.hnsfans.com")).toMatch(/http/i);
  });
});

describe("Settings — explorer base URL (Task 11 / S1)", () => {
  it("shows an inline error and disables Save for a malformed URL", async () => {
    renderSettings();
    const input = await screen.findByTestId("explorer-url-input");

    fireEvent.change(input, { target: { value: "not-a-url" } });
    // Trigger `dirty` so the Save footer renders.
    expect(await screen.findByTestId("explorer-url-error")).toBeInTheDocument();
    const saveButton = await screen.findByTestId("settings-save");
    expect(saveButton).toBeDisabled();
  });

  it("saves a normalized (no trailing slash) URL and clears dirty state", async () => {
    renderSettings();
    const input = await screen.findByTestId("explorer-url-input");

    fireEvent.change(input, { target: { value: "https://my.explorer.example/" } });
    expect(screen.queryByTestId("explorer-url-error")).toBeNull();

    const saveButton = await screen.findByTestId("settings-save");
    expect(saveButton).not.toBeDisabled();
    fireEvent.click(saveButton);

    // The explorer is a protected setting: it is sent, normalized, to be
    // confirmed in the secure window, and never through update_setting.
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
        // No wallet is active: mainnet's own explorer (spec 2026-12-10 R2).
        changes: [{ key: "explorer_api_url.main", value: "https://my.explorer.example" }],
      }),
    );
    expect(
      invokeMock.mock.calls.some(
        (c) => c[0] === "update_setting" && c[1]?.key === "explorer_api_url",
      ),
    ).toBe(false);
    await waitFor(() => expect(screen.queryByTestId("settings-save")).toBeNull());
  });
});

describe("Settings — the explorer of the active wallet's network (spec 2026-12-10 R2)", () => {
  it("shows and saves a regtest wallet's own explorer, not mainnet's", async () => {
    loadSettings({
      "explorer_api_url.main": "https://main.example",
      "explorer_api_url.regtest": "http://127.0.0.1:8790",
    });
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "list_wallet_profiles"
        ? Promise.resolve([
            { id: "p1", label: "W", kind: "mnemonic_hot", network: "regtest", active: true },
          ])
        : routeSettingsCommand(cmd),
    );
    renderSettings();
    const input = await screen.findByTestId("explorer-url-input");
    await waitFor(() => expect(input).toHaveValue("http://127.0.0.1:8790"));
    expect(screen.getByText("Explorer base URL for regtest (reads)")).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "http://127.0.0.1:8799" } });
    fireEvent.click(await screen.findByTestId("settings-save"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
        changes: [{ key: "explorer_api_url.regtest", value: "http://127.0.0.1:8799" }],
      }),
    );
  });
});

describe("Settings — the explorer field's placeholder follows the wallet's network", () => {
  // Regression (QA 2026-12-09): a regtest wallet's field showed
  // https://api.hnsfans.com, though no explorer is used there unless one is set.
  const withProfile = (network: string) =>
    invokeMock.mockImplementation((cmd: string) =>
      cmd === "list_wallet_profiles"
        ? Promise.resolve([{ id: "p1", label: "W", kind: "mnemonic_hot", network, active: true }])
        : routeSettingsCommand(cmd),
    );

  it("names HNSFans for a mainnet wallet", async () => {
    withProfile("mainnet");
    renderSettings();
    const input = await screen.findByTestId("explorer-url-input");
    await waitFor(() => expect(input).toHaveAttribute("placeholder", "https://api.hnsfans.com"));
  });

  it("says there is none by default for a regtest wallet", async () => {
    withProfile("regtest");
    renderSettings();
    const input = await screen.findByTestId("explorer-url-input");
    await waitFor(() =>
      expect(input).toHaveAttribute(
        "placeholder",
        "None on regtest: set one to read from an explorer",
      ),
    );
  });
});
