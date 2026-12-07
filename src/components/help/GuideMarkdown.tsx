import ReactMarkdown, { type Components } from "react-markdown";
import { Link } from "react-router-dom";
import { openExternal } from "../../lib/openExternal";
import { guideImage, linkTarget } from "../../lib/guides";

const LINK = "text-blue-700 hover:underline";

const COMPONENTS: Components = {
  h2: ({ children }) => (
    <h3 className="mt-5 mb-2 text-base font-semibold text-gray-900">{children}</h3>
  ),
  p: ({ children }) => <p className="my-2">{children}</p>,
  ul: ({ children }) => <ul className="my-2 list-disc space-y-1 pl-5">{children}</ul>,
  ol: ({ children }) => <ol className="my-2 list-decimal space-y-1 pl-5">{children}</ol>,
  strong: ({ children }) => <strong className="font-semibold text-gray-900">{children}</strong>,
  code: ({ children }) => (
    <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-[0.85em] break-all">
      {children}
    </code>
  ),
  img: ({ src, alt }) => {
    const url = guideImage(typeof src === "string" ? src : undefined);
    return url ? (
      <img
        src={url}
        alt={alt ?? ""}
        // The pictures are shot at 2x (screenshots/shoot.ts): show them at
        // their CSS size, as the screen looked.
        onLoad={(e) => {
          e.currentTarget.style.width = `${e.currentTarget.naturalWidth / 2}px`;
        }}
        className="my-3 block max-w-full rounded border border-gray-200"
      />
    ) : null;
  },
  a: ({ href, children }) => {
    const t = linkTarget(href);
    if (t.kind === "app")
      return (
        <Link to={t.to} className={LINK}>
          {children}
        </Link>
      );
    if (t.kind === "external")
      return (
        <a
          href={t.url}
          className={LINK}
          onClick={(e) => {
            e.preventDefault();
            void openExternal(t.url);
          }}
        >
          {children}
        </a>
      );
    return <span>{children}</span>;
  },
};

/** A guide's Markdown; links go through `linkTarget`, pictures through `guideImage`. */
export function GuideMarkdown({ text }: { text: string }) {
  return (
    <div className="text-sm leading-relaxed text-gray-700">
      <ReactMarkdown components={COMPONENTS}>{text}</ReactMarkdown>
    </div>
  );
}
