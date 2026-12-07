/**
 * The screenshots, one entry each: the file written to docs/assets/<file>.png,
 * the route to open, and what to do there before the shot.
 */
import type { Locator, Page } from "playwright";

export interface Scene {
  file: string;
  route: string;
  prepare?: (page: Page) => Promise<void>;
  /** Shoot only this part of the screen, unframed: a guide's picture. */
  clip?: (page: Page) => Locator;
}

/** The bridge dialog, filled in for BNB Chain. */
async function fillBridge(page: Page) {
  await page.getByRole("button", { name: /Bridge…/ }).click();
  await page.getByLabel("To chain").selectOption({ label: "BNB Chain" });
  // EIP-55's own example address: well-formed, nobody's wallet.
  await page.getByLabel("Address on that chain").fill("0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
  await page.getByLabel("Amount (HNS)").fill("12000");
}

export const SCENES: Scene[] = [
  { file: "wallet", route: "/" },
  { file: "names", route: "/names" },
  // A name of ours that is also an applied-for string in ICANN's 2026 round:
  // the ICANN badge in the header and the row in Details.
  { file: "name", route: "/names/atlas" },
  { file: "market", route: "/market" },
  {
    file: "market-listings",
    route: "/market",
    prepare: async (page) => {
      await page.getByRole("tab", { name: "My listings" }).click();
    },
  },
  // The exchange: the order book over Nostr, then the trades, one of them
  // waiting for our confirmation.
  { file: "exchange", route: "/exchange" },
  {
    file: "exchange-trades",
    route: "/exchange",
    prepare: async (page) => {
      await page.getByRole("tab", { name: /^My trades/ }).click();
      // Off the tab, so its tooltip does not cover the page.
      await page.mouse.move(0, 0);
    },
  },
  // Rosen: HNS out to another chain, the quote for BNB Chain.
  { file: "bridge", route: "/exchange", prepare: fillBridge },
  { file: "activity", route: "/activity" },
  { file: "settings", route: "/settings" },
  { file: "help", route: "/help" },

  // The guides' pictures (docs/guides/*.md), each the part of the screen its
  // steps talk about.
  {
    file: "guides/bridge-card",
    route: "/exchange",
    clip: (page) =>
      page
        .locator("section")
        .filter({ has: page.getByRole("heading", { name: "Bridge HNS to other chains" }) }),
  },
  {
    file: "guides/bridge",
    route: "/exchange",
    prepare: fillBridge,
    clip: (page) => page.locator("[data-dialog-panel]"),
  },
  {
    file: "guides/bid",
    route: "/names/meridian",
    prepare: async (page) => {
      await page.getByLabel("Bid (HNS)").fill("25");
      await page.getByLabel("Lockup (HNS)").fill("40");
    },
    // The innermost block holding the form: DOM order puts it last.
    clip: (page) =>
      page
        .locator("div")
        .filter({ has: page.getByText("Place Bid", { exact: true }) })
        .filter({ has: page.getByText("Fee rate override") })
        .last(),
  },
  {
    file: "guides/buy",
    route: "/market",
    prepare: async (page) => {
      // Tall enough that the listing panel shows whole instead of scrolling.
      await page.setViewportSize({ width: 1400, height: 1500 });
      await page.getByTestId("market-row").first().click();
    },
    clip: (page) => page.getByTestId("listing-detail"),
  },
  {
    file: "guides/sell",
    route: "/market",
    prepare: async (page) => {
      // Narrow, so the rows are not mostly empty space beside a guide's text.
      await page.setViewportSize({ width: 1000, height: 900 });
      await page.getByRole("tab", { name: "My listings" }).click();
    },
    clip: (page) => page.getByRole("main").getByRole("list").first(),
  },
  {
    file: "guides/exchange",
    route: "/exchange",
    clip: (page) =>
      page
        .locator("div")
        .filter({ has: page.getByRole("tab", { name: "Order book" }) })
        .filter({ has: page.getByRole("heading", { name: "Buy HNS" }) })
        .last(),
  },
];
