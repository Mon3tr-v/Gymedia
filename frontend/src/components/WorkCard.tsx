import type { ReactNode } from "react";
import { AlertTriangle, CheckCircle2, Clock, EyeOff } from "lucide-react";
import { cn, KIND_LABEL, kindRootDir, workCloudPath } from "@/lib/utils";
import type { Work } from "@/lib/types";
import { Badge } from "@/components/ui/badge";
import { Progress } from "@/components/ui/progress";
import { Poster } from "@/components/Poster";

export function WorkCard({
  work,
  onOpen,
  selected,
  onToggle,
  footer,
  accent,
}: {
  work: Work;
  onOpen?: () => void;
  selected?: boolean;
  onToggle?: () => void;
  footer?: ReactNode;
  accent?: "staged" | "incomplete" | "library";
}) {
  const stats = work.stats;
  const pct = stats && stats.required > 0 ? (stats.present / stats.required) * 100 : stats?.complete ? 100 : 0;
  return (
    <div
      className={cn(
        "glass flex flex-col gap-4 p-4 transition-all sm:flex-row",
        selected && "ring-2 ring-indigo-400/70",
        accent === "incomplete" && work.needsAttention && "border-amber-300/80 bg-amber-50/40",
      )}
    >
      {onToggle && (
        <label className="flex cursor-pointer items-start pt-1">
          <input
            type="checkbox"
            checked={!!selected}
            onChange={onToggle}
            className="h-4 w-4 accent-indigo-600"
          />
        </label>
      )}
      <button onClick={onOpen} className="shrink-0 self-start overflow-hidden rounded-2xl shadow-md transition hover:scale-[1.02]">
        <Poster path={work.posterPath} alt={work.title} className="h-36 w-24" size="w185" />
      </button>

      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-start gap-x-2 gap-y-1">
          <button onClick={onOpen} className="min-w-0 max-w-full break-words text-left text-base font-semibold text-slate-900 hover:text-indigo-600">
            {work.title}
            {work.year ? <span className="ml-1 font-normal text-slate-500">({work.year})</span> : null}
          </button>
          <div className="ml-auto flex flex-wrap items-center gap-1.5">
            <Badge variant="info">{KIND_LABEL[work.kind] || work.kind}</Badge>
            {stats && (
              <Badge variant={stats.complete ? "success" : "danger"}>
                {stats.complete ? (
                  <>
                    <CheckCircle2 className="h-3 w-3" /> 完整
                  </>
                ) : (
                  <>缺 {stats.missing} 项</>
                )}
              </Badge>
            )}
            {stats && stats.unreleased > 0 && (
              <Badge variant="secondary">
                <Clock className="h-3 w-3" /> 未播 {stats.unreleased}
              </Badge>
            )}
            {stats && stats.ignored > 0 && (
              <Badge variant="outline">
                <EyeOff className="h-3 w-3" /> 已忽略 {stats.ignored}
              </Badge>
            )}
          </div>
        </div>

        {work.needsAttention && work.attentionNote && (
          <div className="mt-2 flex items-start gap-1.5 rounded-xl border border-amber-200/80 bg-amber-50/80 px-3 py-2 text-xs text-amber-800">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="line-clamp-2 min-w-0 break-words">{work.attentionNote}</span>
          </div>
        )}

        {stats && (
          <div className="mt-3 flex items-center gap-3">
            <Progress value={pct} className="h-2" />
            <span className="shrink-0 text-xs font-medium text-slate-600">
              {stats.present}/{stats.required}
            </span>
          </div>
        )}

        {work.missingPreview && work.missingPreview.length > 0 && (
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            {work.missingPreview.map((m) => (
              <span
                key={m}
                className="max-w-[240px] truncate rounded-lg bg-rose-50/80 px-2 py-0.5 text-[11px] text-rose-700"
                title={m}
              >
                {m}
              </span>
            ))}
            {(stats?.missing || 0) > work.missingPreview.length && (
              <span className="text-[11px] text-slate-400">等共缺 {stats?.missing} 项</span>
            )}
          </div>
        )}

        <div
          className="mt-2 flex items-center gap-1 truncate font-mono text-[11px] text-slate-400"
          title={workCloudPath(work.kind, work.category, work.folderName)}
        >
          {kindRootDir(work.kind) && (
            <>
              <span className="shrink-0 font-sans text-[10px] font-medium text-slate-500">
                {kindRootDir(work.kind)}
              </span>
              <span className="text-slate-300">/</span>
            </>
          )}
          {work.category && (
            <>
              <span className="shrink-0 rounded bg-indigo-50 px-1.5 py-0.5 font-sans text-[10px] font-medium text-indigo-600">
                {work.category}
              </span>
              <span className="text-slate-300">/</span>
            </>
          )}
          <span className="truncate">{work.folderName}</span>
        </div>

        {(footer || onOpen) && <div className="mt-3 flex flex-wrap items-center gap-2">{footer}</div>}
      </div>
    </div>
  );
}
