/**
 * The chunk a module goes to depends on the package it belongs to, never on
 * how the installer named the directories above it.
 *
 * pnpm writes a package's peers into its directory name
 * (`react-router@7.18.7_react-dom@19.2.7_react@19.2.7`) and, on Windows,
 * cuts names longer than 60 characters down to a hash. A rule that looked for
 * "react-dom" anywhere in the path therefore sorted react-router with
 * react-dom on macOS and Linux and away from it on Windows, where the two
 * vendor chunks then imported each other and the app opened as a blank
 * window (v0.8.2 and v0.9.0).
 */
import { describe, it, expect } from "vitest";
import { chunkOf } from "./vite.chunks";

const ROOT = "/repo/node_modules/.pnpm";
/** The same module as pnpm lays it out with full names and with names cut to 60 characters. */
const layouts = (full: string, cut: string, rest: string) => [
  `${ROOT}/${full}/node_modules/${rest}`,
  `${ROOT}/${cut}/node_modules/${rest}`,
];

describe("chunkOf", () => {
  it.each([
    [
      "react-router",
      "vendor",
      layouts(
        "react-router@7.18.7_@types+react@19.2.17_react-dom@19.2.7_react@19.2.7__react@19.2.7",
        "react-router@7.18.7_@types+_b0a2a25db9e8a7f1a36b4bd4e1f7c9a3",
        "react-router/dist/development/index.mjs",
      ),
    ],
    [
      "@floating-ui/react-dom",
      "vendor",
      layouts(
        "@floating-ui+react-dom@2.1.9_react-dom@19.2.7_react@19.2.7__react@19.2.7",
        "@floating-ui+react-dom@2.1._70cea0f49cccbfb640edc9f6abf0add2",
        "@floating-ui/react-dom/dist/floating-ui.react-dom.mjs",
      ),
    ],
    [
      "@tanstack/react-table",
      "vendor-tanstack",
      layouts(
        "@tanstack+react-table@8.21.3_react-dom@19.2.7_react@19.2.7__react@19.2.7",
        "@tanstack+react-table@8.21._5d1c0a8f3b7e4c2d9a6f1e0b3c7d8a94",
        "@tanstack/react-table/build/lib/index.mjs",
      ),
    ],
    [
      "react-markdown",
      "vendor-markdown",
      layouts(
        "react-markdown@10.1.0_@types+react@19.2.17_react@19.2.7",
        "react-markdown@10.1.0_@type_1f2e3d4c5b6a79880716253443526170",
        "react-markdown/lib/index.js",
      ),
    ],
  ])("%s goes to %s in either layout", (_, chunk, ids) => {
    expect(ids.map(chunkOf)).toEqual([chunk, chunk]);
  });

  it("keeps React, react-dom and the scheduler they share in one chunk", () => {
    // react-dom needs the other two while it loads: apart, the chunks import
    // each other and the scheduler is not there yet when react-dom asks.
    const ids = [
      `${ROOT}/react@19.2.7/node_modules/react/index.js`,
      `${ROOT}/react-dom@19.2.7_react@19.2.7/node_modules/react-dom/client.js`,
      `${ROOT}/scheduler@0.27.0/node_modules/scheduler/cjs/scheduler.production.js`,
      // The CommonJS plugin's own modules for a package go with it.
      `\0${ROOT}/scheduler@0.27.0/node_modules/scheduler/index.js?commonjs-module`,
      // Windows separators, should an id ever arrive with them.
      "C:\\repo\\node_modules\\.pnpm\\react@19.2.7\\node_modules\\react\\index.js",
    ];
    expect(new Set(ids.map(chunkOf))).toEqual(new Set(["vendor-react"]));
  });

  it("leaves the app's own modules to Rollup, and gives the ICANN list its chunk", () => {
    expect(chunkOf("/repo/src/components/WalletView.tsx")).toBeUndefined();
    expect(chunkOf("/repo/src/data/icann-gtld-2026.json")).toBe("data-icann");
  });
});
