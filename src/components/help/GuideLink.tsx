import { useState } from "react";
import { Link } from "react-router-dom";
import { Dialog } from "../ui/Dialog";
import { guideBySlug, guidePath, type GuideSlug } from "../../lib/guides";
import { GuideMarkdown } from "./GuideMarkdown";

const LINK = "text-sm text-blue-700 hover:underline";

/**
 * "How it works": opens a guide on the Help page, or over the screen with
 * `inDialog`, so a half-filled form keeps what was typed.
 */
export function GuideLink({
  slug,
  inDialog = false,
  className = "",
}: {
  slug: GuideSlug;
  inDialog?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  if (!inDialog)
    return (
      <Link to={guidePath(slug)} state={{ back: true }} className={`${LINK} ${className}`}>
        How it works
      </Link>
    );
  const guide = guideBySlug(slug);
  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        className={`${LINK} cursor-pointer ${className}`}
      >
        How it works
      </button>
      {guide && (
        <Dialog
          open={open}
          onClose={() => setOpen(false)}
          title={guide.title}
          className="max-w-2xl"
        >
          <GuideMarkdown text={guide.body} />
        </Dialog>
      )}
    </>
  );
}
