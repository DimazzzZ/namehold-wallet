/**
 * Settings — the exchange in light mode (spec 2026-12-08 R1, R12): a
 * protected switch, off by default, saved only through the secure window.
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

import { loadSettings } from "../../test/fixtures/settings";
import { renderSettings } from "../../test/fixtures/renderSettings";
import { routeSettingsCommand } from "../../test/fixtures/settingsRoute";
import { LIGHT_MODE_SWITCH, LIGHT_MODE_SWITCH_HELP } from "../../lib/exchangeText";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation(routeSettingsCommand);
  loadSettings();
});

describe("Settings — exchange in light mode", () => {
  it("is off by default, with its one line under it", async () => {
    renderSettings("advanced");
    expect(await screen.findByTestId("exchange-light-mode-checkbox")).not.toBeChecked();
    expect(screen.getByText(LIGHT_MODE_SWITCH)).toBeInTheDocument();
    expect(screen.getByTestId("exchange-light-mode-help")).toHaveTextContent(
      LIGHT_MODE_SWITCH_HELP,
    );
    expect(LIGHT_MODE_SWITCH_HELP).toContain("explorer must agree");
  });

  it("reflects a stored 'true'", async () => {
    loadSettings({ exchange_light_mode: "true" });
    renderSettings("advanced");
    expect(await screen.findByTestId("exchange-light-mode-checkbox")).toBeChecked();
  });

  it("is saved through the secure window, never through update_setting", async () => {
    renderSettings("advanced");
    fireEvent.click(await screen.findByTestId("exchange-light-mode-checkbox"));
    fireEvent.click(screen.getByTestId("settings-save"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("update_protected_settings", {
        changes: [{ key: "exchange_light_mode", value: "true" }],
      }),
    );
    expect(
      invokeMock.mock.calls.some(
        (c) => c[0] === "update_setting" && c[1]?.key === "exchange_light_mode",
      ),
    ).toBe(false);
  });
});
