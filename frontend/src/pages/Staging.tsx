import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CheckCheck, Eye, PackageCheck, RefreshCw, Trash2 } from "lucide-react";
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

export default function Staging() {
  const [items, setItems] = useState<Work[]>([]);
  const [loading, setLoading] = useState(true);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [detailId, setDetailId] = useState<number | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Work | null>(null);
  const { jobs, trackJob } = useJobs();
  const confirmRunning = jobs.some(
    (j) => j.status === "running" && (j.kind === "confirm_work" || j.kind === "confirm_works"),
  );
  // 正在后台确认入库/删除的作品立即从列表隐藏，避免期间 SSE 刷新导致卡片闪烁重现
  const pendingWorkIds = useMemo(() => {
    const ids = new Set<number>();
    for (const j of jobs) {
      if (j.status !== "running") continue;
      if ((j.kind === "confirm_work" || j.kind === "delete_work") && typeof j.meta?.workId === "number") {
        ids.add(j.meta.workId);
      }
      if (j.kind === "confirm_works" && Array.isArray(j.meta?.ids)) {
        for (const id of j.meta.ids) if (typeof id === "number") ids.add(id);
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
      const r = await api<{ items: Work[] }>("/api/works?status=staged");
      setItems(r.items || []);
      setSelected((prev) => new Set(Array.from(prev).filter((id) => r.items.some((w) => w.id === id))));
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载中转站失败");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useAppEvents((ev) => {
    if (ev.type === "job" && isJobFinal(ev.payload)) {
      const j = ev.payload as Job;
      if ((j.kind === "confirm_work" || j.kind === "delete_work") && typeof j.meta?.workId === "number") {
        setItems((prev) => prev.filter((w) => w.id !== j.meta.workId));
      }
      if (j.kind === "confirm_works" && Array.isArray(j.result?.succeeded)) {
        const done = new Set<number>(j.result.succeeded.map((x: any) => x.id));
        setItems((prev) => prev.filter((w) => !done.has(w.id)));
      }
    }
    const jobFinished = ev.type === "job" && isJobFinal(ev.payload);
    if (ev.type !== "work" && !jobFinished) return;
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => load(true), 400);
  });

  const toggle = (id: number) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleAll = () => {
    setSelected((prev) =>
      prev.size === displayItems.length ? new Set() : new Set(displayItems.map((w) => w.id)),
    );
  };

  const confirmBatch = async () => {
    if (selected.size === 0 || confirmRunning) return;
    const ids = Array.from(selected);
    const idSet = new Set(ids);
    try {
      const r = await api<{ job: Job }>("/api/works/confirm", {
        method: "POST",
        body: { ids },
      });
      trackJob(r.job);
      // 立即从当前列表移除选中项（后台完成后 SSE 会再次校准；失败时会自动恢复）
      setItems((prev) => prev.filter((w) => !idSet.has(w.id)));
      setSelected(new Set());
    } catch (e: any) {
      toast.error(e.message || "提交批量入库失败");
    }
  };

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="flex-1">
          <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
            <PackageCheck className="h-5 w-5 text-indigo-500" /> 中转站
            <span className="rounded-full bg-indigo-100/80 px-2 py-0.5 text-xs font-medium text-indigo-700">
              {displayItems.length} 个作品
            </span>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="ghost" size="sm" onClick={toggleAll} disabled={displayItems.length === 0}>
            <CheckCheck /> {selected.size === displayItems.length && displayItems.length > 0 ? "取消全选" : "全选"}
          </Button>
          <Button variant="gradient" onClick={confirmBatch} disabled={selected.size === 0 || confirmRunning}>
            <PackageCheck />
            确认入库{selected.size > 0 ? `（${selected.size}）` : ""}
          </Button>
          <Button variant="outline" size="icon" onClick={() => load()} title="刷新">
            <RefreshCw />
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : displayItems.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <PackageCheck className="mx-auto h-10 w-10 text-slate-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">中转站是空的</div>
        </Card>
      ) : (
        <div className="grid gap-6">
          {displayItems.map((w) => (
            <WorkCard
              key={w.id}
              work={w}
              accent="staged"
              selected={selected.has(w.id)}
              onToggle={() => toggle(w.id)}
              onOpen={() => setDetailId(w.id)}
              footer={
                <>
                  <Button size="sm" variant="outline" onClick={() => setDetailId(w.id)}>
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
        onChanged={() => load(true)}
        allowConfirm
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
          setSelected((prev) => {
            const next = new Set(prev);
            next.delete(target.id);
            return next;
          });
          setDetailId((cur) => (cur === target.id ? null : cur));
        }}
      />
    </div>
  );
}
