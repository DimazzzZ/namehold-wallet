/**
 * Task guides shown on the Help page. Each is a Markdown file in
 * `docs/guides/`, so it also reads on GitHub.
 */

export interface Guide {
  slug: GuideSlug;
  title: string;
  summary: string;
  /** The Markdown after the title. */
  body: string;
}

/** Help page order. */
const ORDER = [
  "start-quickly-in-light-mode",
  "run-a-node",
  "sell-hns-on-another-chain",
  "get-a-name-at-auction",
  "buy-a-listed-name",
  "sell-a-name",
  "trade-hns-for-btc",
] as const;

export type GuideSlug = (typeof ORDER)[number];

const FILES = import.meta.glob<string>(["../../docs/guides/*.md", "!../../docs/guides/README.md"], {
  query: "?raw",
  import: "default",
  eager: true,
});

function parse(slug: GuideSlug, text: string): Guide {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const at = lines.findIndex((l) => l.startsWith("# "));
  const title = at >= 0 ? lines[at]!.slice(2).trim() : slug;
  const body = lines
    .slice(at + 1)
    .join("\n")
    .trim();
  // Plain text: the list row is itself a link, so the summary carries none.
  const summary = (body.split(/\n\s*\n/)[0] ?? "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*|`/g, "")
    .trim();
  return { slug, title, summary, body };
}

export const GUIDES: Guide[] = ORDER.flatMap((slug) => {
  const text = FILES[`../../docs/guides/${slug}.md`];
  return text == null ? [] : [parse(slug, text)];
});

const IMAGES = import.meta.glob<string>("../../docs/assets/guides/*.png", {
  query: "?url",
  import: "default",
  eager: true,
});

/**
 * A guide picture's bundled URL. Guides point at `../assets/guides/<file>.png`,
 * which GitHub shows too; any other picture (a web address among them) is not
 * shown.
 */
export function guideImage(src: string | undefined): string | undefined {
  const file = /^\.\.\/assets\/guides\/([\w-]+\.png)$/.exec(src ?? "")?.[1];
  return file ? IMAGES[`../../docs/assets/guides/${file}`] : undefined;
}

export const guideBySlug = (slug: string): Guide | undefined => GUIDES.find((g) => g.slug === slug);

export const guidePath = (slug: GuideSlug): string => `/help/${slug}`;

export type LinkTarget =
  { kind: "app"; to: string } | { kind: "external"; url: string } | { kind: "none" };

/** Where a guide link goes: an app screen, a web page, or nowhere. */
export function linkTarget(href: string | undefined): LinkTarget {
  if (!href) return { kind: "none" };
  if (href.startsWith("/") && !href.startsWith("//")) return { kind: "app", to: href };
  if (href.startsWith("https://")) return { kind: "external", url: href };
  return { kind: "none" };
}
