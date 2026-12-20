import { useCallback, useEffect, useRef, useState } from "react";
import { ListChecks, Loader2, RefreshCw, Trash2, Wrench } from "lucide-react";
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

export default function Incomplete() {
  const [items, setItems] = useState<Work[]>([]);
  const [loading, setLoading] = useState(true);
  const [detailId, setDetailId] = useState<number | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<Work | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const timer = useRef<number | undefined>(undefined);

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: Work[] }>("/api/works?status=incomplete");
      setItems(r.items || []);
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载不完整作品失败");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useAppEvents((ev) => {
    if (ev.type !== "work" && ev.type !== "alert") return;
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => load(true), 400);
  });

  const refresh = async () => {
    setRefreshing(true);
    try {
      const r = await api<{ checked: number; changed: number }>("/api/works/refresh", { method: "POST" });
      if (r.changed > 0) toast.warning(`已检查 ${r.checked} 个作品，${r.changed} 个有内容更新`);
      else toast.success(`已检查 ${r.checked} 个作品，暂无变化`);
      load();
    } catch (e: any) {
      toast.error(e.message || "刷新失败");
    } finally {
      setRefreshing(false);
    }
  };

  const attentionCount = items.filter((w) => w.needsAttention).length;

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="flex-1">
          <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
            <ListChecks className="h-5 w-5 text-amber-500" /> 不完整作品
            <span className="rounded-full bg-amber-100/80 px-2 py-0.5 text-xs font-medium text-amber-700">
              {items.length} 个
            </span>
            {attentionCount > 0 && (
              <span className="rounded-full bg-rose-100/80 px-2 py-0.5 text-xs font-medium text-rose-700">
                {attentionCount} 个有更新
              </span>
            )}
          </div>
        </div>
        <div className="flex gap-2">
          <Button variant="outline" onClick={refresh} disabled={refreshing}>
            {refreshing ? <Loader2 className="animate-spin" /> : <RefreshCw />}
            检查更新
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : items.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <ListChecks className="mx-auto h-10 w-10 text-emerald-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">没有不完整的作品</div>
        </Card>
      ) : (
        <div className="grid gap-6">
          {items.map((w) => (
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
          await api(`/api/works/${deleteTarget.id}?deleteFiles=${del ? "true" : "false"}`, { method: "DELETE" });
          toast.success(del ? `已删除《${deleteTarget.title}》（含云盘文件）` : `已删除《${deleteTarget.title}》`);
          setDetailId((cur) => (cur === deleteTarget.id ? null : cur));
          await load(true);
        }}
      />
    </div>
  );
}
