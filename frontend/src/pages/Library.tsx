import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Eye, LibraryBig, RefreshCw, Search, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { isJobFinal, useJobs } from "@/lib/jobs";
import type { Job, Work } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { Input } from "@/components/ui/input";
import { WorkCard } from "@/components/WorkCard";
import { WorkDetailDialog } from "@/components/WorkDetailDialog";
import { DeleteConfirmDialog } from "@/components/DeleteConfirmDialog";

const PAGE_SIZE = 50;

export default function Library() {
  const [items, setItems] = useState<Work[]>([]);
  const [loading, setLoading] = useState(true);
  const [page, setPage] = useState(1);
  const [total, setTotal] = useState(0);
  const [q, setQ] = useState("");
  const [detailId, setDetailId] = useState<number | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Work | null>(null);
  const reloadTimer = useRef<number | undefined>(undefined);
  const { jobs, trackJob } = useJobs();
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

  const load = useCallback(async (query: string, p: number, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: Work[]; total: number }>(
        `/api/works?status=library&page=${p}&pageSize=${PAGE_SIZE}${query.trim() ? `&q=${encodeURIComponent(query.trim())}` : ""}`,
      );
      setItems(r.items || []);
      setTotal(r.total ?? (r.items || []).length);
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载媒体库失败");
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    load(q, page);
  }, [page]);

  useEffect(() => {
    if (!loading && page > 1 && displayItems.length === 0 && total > 0) {
      setPage((p) => Math.max(1, p - 1));
    }
  }, [loading, page, displayItems.length, total]);

  useEffect(() => {
    return () => {
      if (reloadTimer.current) window.clearTimeout(reloadTimer.current);
    };
  }, []);

  useAppEvents((ev) => {
    const jobFinished = ev.type === "job" && isJobFinal(ev.payload);
    if (ev.type !== "work" && ev.type !== "resync" && !jobFinished) return;
    if (reloadTimer.current) window.clearTimeout(reloadTimer.current);
    reloadTimer.current = window.setTimeout(() => load(q, page, true), 400);
  });

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2 text-base font-semibold text-slate-900">
            <LibraryBig className="h-5 w-5 text-emerald-500" /> 媒体库
            <span className="rounded-full bg-emerald-100/80 px-2 py-0.5 text-xs font-medium text-emerald-700">
              {displayItems.length} 个作品
            </span>
          </div>
        </div>
        <div className="flex w-full items-center gap-2 sm:w-auto">
          <div className="relative min-w-0 flex-1 sm:w-56 sm:flex-none">
            <Search className="pointer-events-none absolute left-3 top-1/2 z-10 h-4 w-4 -translate-y-1/2 text-slate-600" />
            <Input
              value={q}
              onChange={(e) => setQ(e.target.value)}
              onKeyDown={(e) => {
                if (e.key !== "Enter") return;
                if (page !== 1) setPage(1);
                else load(q, 1);
              }}
              placeholder="搜索标题后回车"
              className="pl-9"
            />
          </div>
          <Button variant="outline" size="icon" onClick={() => load(q, page)} title="刷新">
            <RefreshCw />
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : displayItems.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <LibraryBig className="mx-auto h-10 w-10 text-slate-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">媒体库是空的</div>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-6">
          {displayItems.map((w) => (
            <WorkCard
              key={w.id}
              work={w}
              accent="library"
              onOpen={() => setDetailId(w.id)}
              footer={
                <>
                  <Button size="sm" variant="ghost" onClick={() => setDetailId(w.id)}>
                    <Eye /> 详情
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
        onChanged={() => load(q, page, true)}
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
