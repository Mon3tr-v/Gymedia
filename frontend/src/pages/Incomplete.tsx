import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ListChecks, Loader2, RefreshCw, Trash2, Wrench } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { isJobFinal, useJobs } from "@/lib/jobs";
import type { Job, Work } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { WorkCard } from "@/components/WorkCard";
import { WorkDetailDialog } from "@/components/WorkDetailDialog";
import { DeleteConfirmDialog } from "@/components/DeleteConfirmDialog";

const PAGE_SIZE = 50;

export default function Incomplete() {
  const [items, setItems] = useState<Work[]>([]);
  const [loading, setLoading] = useState(true);
  const [page, setPage] = useState(1);
  const [total, setTotal] = useState(0);
  const [detailId, setDetailId] = useState<number | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Work | null>(null);
  const [startingRefresh, setStartingRefresh] = useState(false);
  const { jobs, trackJob } = useJobs();
  const refreshRunning = jobs.some((j) => j.status === "running" && j.kind === "refresh_works");
  const pendingWorkIds = useMemo(() => {
    const ids = new Set<number>();
    for (const j of jobs) {
      if (j.status === "running" && j.kind === "delete_work" && typeof j.meta?.workId === "number") {
        ids.add(j.meta.workId);
      }
    }
    return ids;
  }, [jobs]);
  const displayItems = useMemo(
    () => items.filter((w) => !pendingWorkIds.has(w.id)),
    [items, pendingWorkIds],
  );
  const timer = useRef<number | undefined>(undefined);

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: Work[]; total: number }>(
        `/api/works?status=incomplete&page=${page}&pageSize=${PAGE_SIZE}`,
      );
      setItems(r.items || []);
      setTotal(r.total ?? (r.items || []).length);
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载不完整作品失败");
    } finally {
      setLoading(false);
    }
  }, [page]);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    return () => {
      if (timer.current) window.clearTimeout(timer.current);
    };
  }, []);

  useEffect(() => {
    if (!loading && page > 1 && displayItems.length === 0 && total > 0) {
      setPage((p) => Math.max(1, p - 1));
    }
  }, [loading, page, displayItems.length, total]);

  useAppEvents((ev) => {
    const jobFinished = ev.type === "job" && isJobFinal(ev.payload);
    if (ev.type !== "work" && ev.type !== "alert" && ev.type !== "resync" && !jobFinished) return;
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => load(true), 400);
  });

  const refresh = async () => {
    if (refreshRunning || startingRefresh) return;
    setStartingRefresh(true);
    try {
      const r = await api<{ job: Job }>("/api/works/refresh", { method: "POST" });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "启动检查更新失败");
    } finally {
      setStartingRefresh(false);
    }
  };

  const attentionCount = displayItems.filter((w) => w.needsAttention).length;

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2 text-base font-semibold text-slate-900">
            <ListChecks className="h-5 w-5 text-amber-500" /> 不完整作品
            <span className="rounded-full bg-amber-100/80 px-2 py-0.5 text-xs font-medium text-amber-700">
              {displayItems.length} 个
            </span>
            {attentionCount > 0 && (
              <span className="rounded-full bg-rose-100/80 px-2 py-0.5 text-xs font-medium text-rose-700">
                {attentionCount} 个有更新
              </span>
            )}
          </div>
        </div>
        <div className="flex gap-2">
          <Button variant="outline" onClick={refresh} disabled={startingRefresh || refreshRunning}>
            {startingRefresh || refreshRunning ? <Loader2 className="animate-spin" /> : <RefreshCw />}
            {refreshRunning ? "检查中…" : "检查更新"}
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : displayItems.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <ListChecks className="mx-auto h-10 w-10 text-emerald-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">没有不完整的作品</div>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-6">
          {displayItems.map((w) => (
            <WorkCard
              key={w.id}
              work={w}
              accent="incomplete"
              onOpen={() => setDetailId(w.id)}
              footer={
                <>
                  <Button size="sm" variant={w.needsAttention ? "gradient" : "outline"} onClick={() => setDetailId(w.id)}>
                    <Wrench /> 处理
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="text-rose-600 hover:bg-rose-50/70"
                    onClick={() => setDeleteTarget(w)}
                  >
                    <Trash2 /> 删除
                  </Button>
                </>
              }
            />
          ))}
        </div>
      )}

      {total > PAGE_SIZE && (
        <div className="flex flex-wrap items-center justify-center gap-3 text-xs text-slate-500">
          <Button variant="outline" size="sm" disabled={page <= 1} onClick={() => setPage((p) => Math.max(1, p - 1))}>
            上一页
          </Button>
          <span>
            第 {page} / {Math.max(1, Math.ceil(total / PAGE_SIZE))} 页 · 共 {total} 个作品
          </span>
          <Button
            variant="outline"
            size="sm"
            disabled={page >= Math.ceil(total / PAGE_SIZE)}
            onClick={() => setPage((p) => p + 1)}
          >
            下一页
          </Button>
        </div>
      )}

      <WorkDetailDialog
        workId={detailId}
        open={detailId !== null}
        onOpenChange={(o) => !o && setDetailId(null)}
        onChanged={() => load(true)}
        allowIgnore
      />
      <DeleteConfirmDialog
        open={deleteTarget !== null}
        onOpenChange={(o) => !o && setDeleteTarget(null)}
        title="删除作品"
        targetName={deleteTarget ? `${deleteTarget.title}${deleteTarget.year ? ` (${deleteTarget.year})` : ""}` : ""}
        description="默认仅删除 Gymedia 记录，云盘文件保留。"
        deleteFilesLabel="同时删除云盘上的作品目录与全部文件"
        onConfirm={async (del) => {
          if (!deleteTarget) return;
          const target = deleteTarget;
          const r = await api<{ job: Job }>(`/api/works/${target.id}?deleteFiles=${del ? "true" : "false"}`, {
            method: "DELETE",
          });
          trackJob(r.job);
          setItems((prev) => prev.filter((w) => w.id !== target.id));
          setDetailId((cur) => (cur === target.id ? null : cur));
        }}
      />
    </div>
  );
}
