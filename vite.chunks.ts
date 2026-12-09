/**
 * Which chunk of the production bundle a module goes to (Rollup's
 * `manualChunks`). Vendor code is split into a few chunks so that no single
 * one crosses Vite's 500 kB warning threshold.
 *
 * A module is sorted by the package it belongs to, never by its whole path:
 * the directories above a package are the installer's business. pnpm writes a
 * package's peers into its directory name
 * (`react-router@7.18.7_react-dom@19.2.7_react@19.2.7`) and on Windows cuts
 * names past 60 characters down to a hash, so a rule that looked for
 * "react-dom" anywhere in the path split the same packages differently there.
 * The two vendor chunks then imported each other, the scheduler was not
 * loaded yet when react-dom asked for it, and the app opened as a blank
 * window (v0.8.2 and v0.9.0 on Windows).
 */

/** React itself. react-dom needs the other two while it loads, so they share a chunk. */
const REACT = new Set(["react", "react-dom", "scheduler"]);

/** The Markdown renderer of the Help page and what it is built from. */
const MARKDOWN = /^(react-markdown$|unified$|remark|rehype|micromark|mdast|hast)/;

/** The npm package `id` belongs to (`react`, `@tanstack/react-table`), or `null` for the app's own code. */
export function packageOf(id: string): string | null {
  const path = id.replace(/\\/g, "/");
  const at = path.lastIndexOf("node_modules/");
  if (at < 0) return null;
  const [scope, name] = path.slice(at + "node_modules/".length).split("/");
  if (!scope) return null;
  return scope.startsWith("@") && name ? `${scope}/${name}` : scope;
}

export function chunkOf(id: string): string | undefined {
  // The committed ICANN strings list (src/data/icann-gtld-2026.json) is a few
  // hundred kB of data that changes on its own schedule: its own chunk keeps
  // it out of the main chunk and lets a data refresh leave the code chunk's
  // hash alone.
  if (id.includes("/src/data/icann-")) return "data-icann";
  const pkg = packageOf(id);
  if (pkg === null) return undefined;
  if (REACT.has(pkg)) return "vendor-react";
  if (MARKDOWN.test(pkg)) return "vendor-markdown";
  if (pkg.startsWith("@tanstack/")) return "vendor-tanstack";
  return "vendor";
}
