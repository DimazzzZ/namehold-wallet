import { Link, useLocation, useNavigate, useParams } from "react-router-dom";
import { ChevronRight } from "lucide-react";
import { Card } from "../ui/Card";
import { Icon } from "../ui/Icon";
import { PageHeader } from "../ui/PageHeader";
import { GUIDES, guideBySlug, guidePath } from "../../lib/guides";
import { GuideMarkdown } from "./GuideMarkdown";

/** "← Back" to the screen whose "How it works" opened the guide, else "← Help". */
function Back() {
  const navigate = useNavigate();
  const cameFromScreen = (useLocation().state as { back?: boolean } | null)?.back === true;
  return cameFromScreen ? (
    <button
      type="button"
      onClick={() => navigate(-1)}
      className="text-sm text-blue-700 hover:underline cursor-pointer"
    >
      ← Back
    </button>
  ) : (
    <Link to="/help" className="text-sm text-blue-700 hover:underline">
      ← Help
    </Link>
  );
}

/** `/help`: the guides; `/help/:slug`: one guide. */
export function HelpPage() {
  const { slug } = useParams();

  if (slug == null)
    return (
      <div className="max-w-3xl">
        <PageHeader title="Help" subtitle="Step-by-step guides, from the start to the result." />
        <Card padded={false}>
          <ul className="divide-y divide-gray-100">
            {GUIDES.map((g) => (
              <li key={g.slug}>
                <Link
                  to={guidePath(g.slug)}
                  className="flex items-center justify-between gap-3 px-4 py-3 hover:bg-gray-50"
                >
                  <span className="min-w-0">
                    <span className="block font-medium text-gray-900">{g.title}</span>
                    <span className="block text-sm text-gray-500">{g.summary}</span>
                  </span>
                  <Icon icon={ChevronRight} size={16} />
                </Link>
              </li>
            ))}
          </ul>
        </Card>
      </div>
    );

  const guide = guideBySlug(slug);
  if (!guide)
    return (
      <div className="max-w-3xl space-y-3">
        <Back />
        <PageHeader title="Guide not found" />
      </div>
    );

  return (
    <div className="max-w-3xl space-y-3">
      <Back />
      <PageHeader title={guide.title} />
      <Card>
        <GuideMarkdown text={guide.body} />
      </Card>
    </div>
  );
}
