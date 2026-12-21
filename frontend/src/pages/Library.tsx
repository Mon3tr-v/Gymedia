import { useCallback, useEffect, useMemo, useState } from "react";
import { Eye, LibraryBig, Loader2, RefreshCw, Search, Trash2 } from "lucide-react";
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

export default function Library() {
  const [items, setItems] = useState<Work[]>([]);
  const [loading, setLoading] = useState(true);
  const [q, setQ] = useState("");
  const [detailId, setDetailId] = useState<number | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Work | null>(null);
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

  const load = useCallback(async (query = q, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: Work[] }>(
        `/api/works?status=library${query.trim() ? `&q=${encodeURIComponent(query.trim())}` : ""}`,
      );
      setItems(r.items || []);
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载媒体库失败");
    } finally {
      if (!silent) setLoading(false);
    }
  }, [q]);

  useEffect(() => {
    load("");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useAppEvents((ev) => {
    const jobFinished = ev.type === "job" && isJobFinal(ev.payload);
    if (ev.type !== "work" && !jobFinished) return;
    load(q, true);
  });

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="flex-1">
          <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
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
              onKeyDown={(e) => e.key === "Enter" && load(q)}
              placeholder="搜索标题后回车"
              className="pl-9"
            />
          </div>
          <Button variant="outline" size="icon" onClick={() => load(q)} title="刷新">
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
        <div className="grid gap-6">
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

      <WorkDetailDialog
        workId={detailId}
        open={detailId !== null}
        onOpenChange={(o) => !o && setDetailId(null)}
        onChanged={() => load(q, true)}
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
