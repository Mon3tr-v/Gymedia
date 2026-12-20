import { useCallback, useEffect, useRef, useState } from "react";
import { CheckCheck, Eye, Loader2, PackageCheck, RefreshCw, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import type { Work } from "@/lib/types";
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
  const [busy, setBusy] = useState(false);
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
    if (ev.type !== "work") return;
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
    setSelected((prev) => (prev.size === items.length ? new Set() : new Set(items.map((w) => w.id))));
  };

  const confirmBatch = async () => {
    if (selected.size === 0) return;
    setBusy(true);
    try {
      const r = await api<{ succeeded: number[]; failed: { id: number; message: string }[] }>("/api/works/confirm", {
        method: "POST",
        body: { ids: Array.from(selected) },
      });
      if (r.succeeded.length > 0) toast.success(`已确认入库 ${r.succeeded.length} 个作品`);
      if (r.failed.length > 0) toast.error(`${r.failed.length} 个作品入库失败：${r.failed[0].message}`);
      setSelected(new Set());
      load();
    } catch (e: any) {
      toast.error(e.message || "批量入库失败");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="flex-1">
          <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
            <PackageCheck className="h-5 w-5 text-indigo-500" /> 中转站
            <span className="rounded-full bg-indigo-100/80 px-2 py-0.5 text-xs font-medium text-indigo-700">
              {items.length} 个作品
            </span>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="ghost" size="sm" onClick={toggleAll} disabled={items.length === 0}>
            <CheckCheck /> {selected.size === items.length && items.length > 0 ? "取消全选" : "全选"}
          </Button>
          <Button variant="gradient" onClick={confirmBatch} disabled={selected.size === 0 || busy}>
            {busy ? <Loader2 className="animate-spin" /> : <PackageCheck />}
            确认入库{selected.size > 0 ? `（${selected.size}）` : ""}
          </Button>
          <Button variant="outline" size="icon" onClick={() => load()} title="刷新">
            <RefreshCw />
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : items.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <PackageCheck className="mx-auto h-10 w-10 text-slate-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">中转站是空的</div>
        </Card>
      ) : (
        <div className="grid gap-6">
          {items.map((w) => (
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
          await api(`/api/works/${deleteTarget.id}?deleteFiles=${del ? "true" : "false"}`, { method: "DELETE" });
          toast.success(del ? `已删除《${deleteTarget.title}》（含云盘文件）` : `已删除《${deleteTarget.title}》`);
          setDetailId((cur) => (cur === deleteTarget.id ? null : cur));
          await load(true);
        }}
      />
    </div>
  );
}
