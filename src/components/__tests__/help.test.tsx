/**
 * Help: the guide registry, how guide links resolve, and the Help page.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import "@testing-library/jest-dom";
import { render, screen, fireEvent } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";

vi.mock("../../lib/openExternal", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/openExternal")>();
  return { ...actual, openExternal: vi.fn() };
});

import { openExternal } from "../../lib/openExternal";
import { GUIDES, guideBySlug, guideImage, guidePath, linkTarget } from "../../lib/guides";
import { GuideMarkdown } from "../help/GuideMarkdown";
import { PRIMARY_ROUTES } from "../../lib/navigation";
import { HelpPage } from "../help/HelpPage";
import { GuideLink } from "../help/GuideLink";

beforeEach(() => vi.clearAllMocks());

function Where() {
  return <div data-testid="where">{useLocation().pathname}</div>;
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/help" element={<HelpPage />} />
        <Route path="/help/:slug" element={<HelpPage />} />
        <Route path="*" element={<Where />} />
      </Routes>
    </MemoryRouter>,
  );
}

describe("linkTarget", () => {
  it("sends an app path to the router and an https link to the browser", () => {
    expect(linkTarget("/exchange")).toEqual({ kind: "app", to: "/exchange" });
    expect(linkTarget("https://app.rosen.tech")).toEqual({
      kind: "external",
      url: "https://app.rosen.tech",
    });
  });

  it("makes nothing of any other link", () => {
    for (const href of [
      "javascript:alert(1)",
      "file:///etc/passwd",
      "http://x.com",
      "//x.com",
      "x",
      undefined,
    ]) {
      expect(linkTarget(href), String(href)).toEqual({ kind: "none" });
    }
  });
});

describe("guide pictures", () => {
  it("shows a picture from docs/assets/guides and no other", () => {
    render(
      <MemoryRouter>
        <GuideMarkdown
          text={[
            "![The bridge dialog](../assets/guides/bridge.png)",
            "![remote](https://example.com/x.png)",
            "![missing](../assets/guides/nope.png)",
            "![outside](../assets/wallet.png)",
          ].join("\n\n")}
        />
      </MemoryRouter>,
    );
    const imgs = screen.getAllByRole("img");
    expect(imgs).toHaveLength(1);
    expect(imgs[0]).toHaveAccessibleName("The bridge dialog");
    expect(imgs[0]!.getAttribute("src")).toMatch(/bridge.*\.png/);
  });
});

describe("Help page", () => {
  it("lists every guide", () => {
    renderAt("/help");
    for (const g of GUIDES) {
      expect(screen.getByRole("link", { name: new RegExp(g.title) })).toHaveAttribute(
        "href",
        guidePath(g.slug),
      );
    }
  });

  it("shows a guide, follows its app links in the app and its web links in the browser", () => {
    const guide = guideBySlug("sell-hns-on-another-chain")!;
    renderAt(guidePath(guide.slug));
    expect(screen.getByRole("heading", { name: guide.title })).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("link", { name: "Rosen" })[0]!);
    expect(openExternal).toHaveBeenCalledWith("https://app.rosen.tech");
    fireEvent.click(screen.getAllByRole("link", { name: "Exchange" })[0]!);
    expect(screen.getByTestId("where")).toHaveTextContent("/exchange");
  });

  it("says when a guide does not exist", () => {
    renderAt("/help/nope");
    expect(screen.getByText("Guide not found")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Help/ })).toHaveAttribute("href", "/help");
  });

  it("takes you back to the screen that opened the guide", () => {
    render(
      <MemoryRouter initialEntries={["/market"]}>
        <Routes>
          <Route path="/help/:slug" element={<HelpPage />} />
          <Route
            path="/market"
            element={
              <>
                <Where />
                <GuideLink slug="buy-a-listed-name" />
              </>
            }
          />
        </Routes>
      </MemoryRouter>,
    );
    fireEvent.click(screen.getByRole("link", { name: "How it works" }));
    fireEvent.click(screen.getByRole("button", { name: "← Back" }));
    expect(screen.getByTestId("where")).toHaveTextContent("/market");
  });

  it("opens a guide over a half-filled form without losing what was typed", () => {
    render(
      <MemoryRouter initialEntries={["/names/x"]}>
        <Routes>
          <Route
            path="/names/x"
            element={
              <>
                <Where />
                <input aria-label="Bid" defaultValue="" />
                <GuideLink slug="get-a-name-at-auction" inDialog />
              </>
            }
          />
        </Routes>
      </MemoryRouter>,
    );
    fireEvent.change(screen.getByLabelText("Bid"), { target: { value: "12" } });
    fireEvent.click(screen.getByRole("button", { name: "How it works" }));
    const title = guideBySlug("get-a-name-at-auction")!.title;
    expect(screen.getByRole("dialog")).toHaveTextContent(title);
    expect(screen.getByTestId("where")).toHaveTextContent("/names/x");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.getByLabelText("Bid")).toHaveValue("12");
  });

  it("is the last item of the sidebar", () => {
    expect(PRIMARY_ROUTES[PRIMARY_ROUTES.length - 1]).toMatchObject({
      key: "help",
      to: "/help",
      label: "Help",
    });
  });
});

describe("guides", () => {
  it("are the seven task guides, in order, each with a title and summary", () => {
    expect(GUIDES.map((g) => g.slug)).toEqual([
      "start-quickly-in-light-mode",
      "run-a-node",
      "sell-hns-on-another-chain",
      "get-a-name-at-auction",
      "buy-a-listed-name",
      "sell-a-name",
      "trade-hns-for-btc",
    ]);
    for (const g of GUIDES) {
      expect(g.title, g.slug).not.toBe(g.slug);
      expect(g.summary.length, g.slug).toBeGreaterThan(20);
      expect(g.summary, g.slug).not.toMatch(/\]\(|\*\*|`/);
    }
  });

  it("include every guide file in docs/guides", () => {
    const files = Object.keys(
      import.meta.glob(["../../../docs/guides/*.md", "!../../../docs/guides/README.md"]),
    ).map((f) => f.split("/").pop()!.replace(/\.md$/, ""));
    expect(files.length).toBeGreaterThan(0);
    expect(GUIDES.map((g) => g.slug).sort()).toEqual(files.sort());
  });

  it("link only to screens the app has", () => {
    const known = new Set([
      ...PRIMARY_ROUTES.map((r) => r.to),
      "/about",
      ...GUIDES.map((g) => guidePath(g.slug)),
    ]);
    for (const g of GUIDES) {
      for (const [, href] of g.body.matchAll(/\]\((\/[^)\s]*)\)/g)) {
        const path = href!.split(/[?#]/)[0]!;
        const ok = known.has(path) || /^\/names\/[^/]+$/.test(path);
        expect(ok, `${g.slug} links to ${href}`).toBe(true);
      }
    }
  });

  it("each show at least one picture, and every picture exists", () => {
    for (const g of GUIDES) {
      const srcs = [...g.body.matchAll(/!\[[^\]]*\]\(([^)\s]+)\)/g)].map((m) => m[1]!);
      expect(srcs.length, g.slug).toBeGreaterThan(0);
      for (const src of srcs) expect(guideImage(src), `${g.slug}: ${src}`).toBeDefined();
    }
  });

  it("link outside only to the sites the plan allows", () => {
    const allowed =
      /^https:\/\/(app\.rosen\.tech|dexscreener\.com|pancakeswap\.finance|metamask\.io)(\/|$)/;
    for (const g of GUIDES) {
      for (const [, href] of g.body.matchAll(/\]\((https?:[^)\s]*)\)/g)) {
        expect(allowed.test(href!), `${g.slug} links to ${href}`).toBe(true);
      }
    }
  });
});
