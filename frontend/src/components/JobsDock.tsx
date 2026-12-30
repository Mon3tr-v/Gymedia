import { AlertTriangle, CheckCircle2, Loader2, X } from "lucide-react";
import { cn } from "@/lib/utils";
import { useJobs } from "@/lib/jobs";
import type { Job } from "@/lib/types";

function jobPercent(job: Job): number {
  if (job.total <= 0) return job.status === "running" ? 0 : 100;
  const pct = Math.round((job.processed / job.total) * 100);
  return Math.max(0, Math.min(100, pct));
}

/** 右下角悬浮后台任务进度：确认入库 / 检查更新 / 删除 / 重试 / 重匹配等，不阻塞页面操作。 */
export function JobsDock() {
  const { jobs, dismissJob } = useJobs();
  if (jobs.length === 0) return null;

  return (
    <div className="pointer-events-none fixed bottom-5 right-5 z-[100] flex max-h-[70vh] w-[min(360px,calc(100vw-2.5rem))] flex-col gap-2 overflow-y-auto sm:bottom-6 sm:right-6">
      {jobs.map((job) => {
        const running = job.status === "running";
        const pct = jobPercent(job);
        const indeterminate = running && job.processed === 0;
        return (
          <div
            key={job.id}
            className={cn(
              "pointer-events-auto overflow-hidden rounded-2xl border border-white/70 bg-white/90 p-3.5 shadow-2xl shadow-slate-900/15 backdrop-blur-2xl transition-all",
              job.status === "failed" && "border-rose-200/90",
              job.status === "partial" && "border-amber-200/90",
            )}
          >
            <div className="flex items-start gap-2.5">
              <span className="mt-0.5 shrink-0">
                {running ? (
                  <Loader2 className="h-4 w-4 animate-spin text-indigo-500" />
                ) : job.status === "failed" ? (
                  <AlertTriangle className="h-4 w-4 text-rose-500" />
                ) : job.status === "partial" ? (
                  <AlertTriangle className="h-4 w-4 text-amber-500" />
                ) : (
                  <CheckCircle2 className="h-4 w-4 text-emerald-500" />
                )}
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex items-start gap-2">
                  <div className="min-w-0 flex-1 break-words text-sm font-medium leading-snug text-slate-900">
                    {job.title}
                  </div>
                  {!running && (
                    <button
                      type="button"
                      onClick={() => dismissJob(job.id)}
                      className="-mr-1 -mt-1 shrink-0 rounded-full p-1 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700"
                      aria-label="关闭"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  )}
                </div>
                <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-slate-200/80">
                  <div
                    className={cn(
                      "h-full rounded-full bg-gradient-to-r from-indigo-500 via-violet-500 to-sky-400 transition-all duration-300",
                      job.status === "failed" && "from-rose-500 to-rose-400",
                      job.status === "partial" && "from-amber-500 to-orange-400",
                      indeterminate && "animate-pulse opacity-70",
                    )}
                    style={{ width: indeterminate ? "100%" : `${pct}%` }}
                  />
                </div>
                <div
                  className={cn(
                    "mt-1.5 flex items-start gap-2 text-[11px] leading-snug",
                    job.status === "failed" ? "text-rose-600" : job.status === "partial" ? "text-amber-600" : "text-slate-500",
                  )}
                >
                  <span className="min-w-0 flex-1 break-all">
                    {running
                      ? job.current || job.message || "处理中…"
                      : job.message || (job.status === "success" ? "已完成" : "已结束")}
                  </span>
                  {job.total > 0 && (
                    <span className="shrink-0 tabular-nums text-slate-400">
                      {job.processed}/{job.total}
                    </span>
                  )}
                </div>
                {job.failed > 0 && (
                  <div className="mt-1 text-[11px] text-rose-500">失败 {job.failed}</div>
                )}
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
}
