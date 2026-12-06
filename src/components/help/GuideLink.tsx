import { Link } from "react-router-dom";
import { guidePath } from "../../lib/guides";

/** "How it works": opens a guide on the Help page. */
export function GuideLink({ slug, className = "" }: { slug: string; className?: string }) {
  return (
    <Link to={guidePath(slug)} className={`text-sm text-blue-700 hover:underline ${className}`}>
      How it works
    </Link>
  );
}
