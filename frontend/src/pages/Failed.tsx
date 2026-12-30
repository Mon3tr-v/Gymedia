import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2, RefreshCw, RotateCcw, SearchCheck, Trash2, TriangleAlert, Wand2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { isJobFinal, useJobs } from "@/lib/jobs";
import { formatBytes, formatTime } from "@/lib/utils";
import type { Candidate, Job, MediaFile } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { DeleteConfirmDialog } from "@/components/DeleteConfirmDialog";
import { RematchDialog } from "@/components/RematchDialog";

const CODE_LABEL: Record<string, string> = {
  probe_failed: "探测失败",
  unmatched: "未匹配到 TMDB",
  parse_failed: "文件名解析失败",
  duplicate: "重复文件",
  transfer_failed: "移动/重命名失败",
  error: "处理异常",
};

function codeVariant(code?: string | null): "danger" | "warning" | "secondary" {
  if (code === "probe_failed" || code === "transfer_failed" || code === "error") return "danger";
  if (code === "unmatched" || code === "parse_failed") return "warning";
  return "secondary";
}

export default function Failed() {
  const [items, setItems] = useState<MediaFile[]>([]);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState<number | null>(null);
  const [startingBatch, setStartingBatch] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<MediaFile | null>(null);
  const { jobs, trackJob } = useJobs();
  const retryAllJob = jobs.find((j) => j.status === "running" && j.kind === "retry_all_failed");
  const retryAllRunning = !!retryAllJob;
  const mediaPending = (id: number) =>
    jobs.some(
      (j) =>
        j.status === "running" &&
        j.meta?.mediaId === id &&
        ["retry_media", "rematch_media", "delete_media"].includes(j.kind),
    );

  const [rematchMedia, setRematchMedia] = useState<MediaFile | null>(null);
  const [rematchCandidate, setRematchCandidate] = useState<Candidate | null>(null);
  const reloadTimer = useRef<number | undefined>(undefined);

  const openRematch = (media: MediaFile, candidate?: Candidate) => {
    setRematchMedia(media);
    setRematchCandidate(candidate || null);
  };

  const load = useCallback(async (p: number, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: MediaFile[]; total: number }>(`/api/media?status=failed&page=${p}&pageSize=20`);
      setItems(r.items || []);
      setTotal(r.total || 0);
      if (!silent) setLoading(false);
    } catch (e: any) {
      if (!silent) {
        toast.error(e.message || "加载失败文件列表出错");
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    load(page);
  }, [page, load]);

  useEffect(() => {
    if (!loading && page > 1 && items.length === 0 && total > 0) {
      setPage((p) => Math.max(1, p - 1));
    }
  }, [loading, page, items.length, total]);

  useEffect(() => {
    return () => {
      if (reloadTimer.current) window.clearTimeout(reloadTimer.current);
    };
  }, []);

  const scheduleReload = useCallback(() => {
    if (reloadTimer.current) window.clearTimeout(reloadTimer.current);
    reloadTimer.current = window.setTimeout(() => load(page, true), 400);
  }, [load, page]);

  useAppEvents((ev) => {
    if (ev.type === "resync") {
      scheduleReload();
      return;
    }
    if (ev.type === "job" && isJobFinal(ev.payload)) {
      const kind = ev.payload.kind;
      if (["retry_media", "rematch_media", "delete_media", "retry_all_failed"].includes(kind)) {
        scheduleReload();
      }
    } else if (ev.type === "work") {
      scheduleReload();
    }
  });

  const retryAll = async () => {
    if (retryAllRunning || startingBatch || total === 0) return;
    setStartingBatch(true);
    try {
      const r = await api<{ job: Job }>("/api/media/retry-failed", { method: "POST" });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "启动全部重试失败");
    } finally {
      setStartingBatch(false);
    }
  };

  const retry = async (m: MediaFile) => {
    if (busyId !== null || mediaPending(m.id) || retryAllRunning) return;
    setBusyId(m.id);
    try {
      const r = await api<{ job: Job }>(`/api/media/${m.id}/retry`, { method: "POST" });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "提交重试失败");
    } finally {
      setBusyId(null);
    }
  };

  const totalPages = Math.max(1, Math.ceil(total / 20));

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2 text-base font-semibold text-slate-900">
            <TriangleAlert className="h-5 w-5 text-rose-500" /> 失败项
            <span className="rounded-full bg-rose-100/80 px-2 py-0.5 text-xs font-medium text-rose-700">{total} 个</span>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="gradient"
            onClick={retryAll}
            disabled={retryAllRunning || startingBatch || loading || total === 0}
            title={retryAllJob?.current ? `正在重试：${retryAllJob.current}` : undefined}
          >
            {retryAllRunning || startingBatch ? <Loader2 className="animate-spin" /> : <RotateCcw />}
            {retryAllJob
              ? `重试中 ${retryAllJob.processed}/${retryAllJob.total}`
              : startingBatch
                ? "正在提交…"
                : "全部重试"}
          </Button>
          <Button variant="outline" onClick={() => load(page)} disabled={loading}>
            {loading ? <Loader2 className="animate-spin" /> : <RefreshCw />} 刷新
          </Button>
        </div>
      </Card>

      {loading ? (
        <Loading className="min-h-[55vh]" />
      ) : items.length === 0 ? (
        <Card className="px-6 py-14 text-center">
          <SearchCheck className="mx-auto h-10 w-10 text-emerald-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">暂无失败项</div>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-6">
          {items.map((m) => (
            <Card key={m.id} className="p-4">
              <div className="flex flex-col gap-3 md:flex-row md:items-start">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="break-all text-sm font-semibold text-slate-900">{m.name}</span>
                    <Badge variant={codeVariant(m.failureCode)}>
                      {CODE_LABEL[m.failureCode || ""] || m.failureCode || "失败"}
                    </Badge>
                  </div>
                  <div className="mt-1.5 break-words text-sm leading-relaxed text-rose-700">{m.failureReason || "未知原因"}</div>
                  <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-[11px] text-slate-400">
                    <span>{formatBytes(m.size)}</span>
                    <span className="break-all">原路径：{m.cloudPath || m.name}</span>
                    <span>更新于 {formatTime(m.updatedAt)}</span>
                    {m.parsed?.title && (
                      <span>
                        解析：{m.parsed.title}
                        {m.parsed.year ? ` (${m.parsed.year})` : ""}
                        {m.parsed.season != null ? ` S${String(m.parsed.season).padStart(2, "0")}E${String(m.parsed.episode ?? 1).padStart(2, "0")}` : ""}
                      </span>
                    )}
                  </div>
                  {m.candidates && m.candidates.length > 0 && (
                    <div className="mt-2.5 flex flex-wrap gap-1.5">
                      {m.candidates.slice(0, 4).map((c) => (
                        <button
                          key={`${c.tmdbType}-${c.tmdbId}`}
                          onClick={() => openRematch(m, c)}
                          className="rounded-xl border border-white/70 bg-white/60 px-2.5 py-1 text-[11px] text-slate-600 transition hover:bg-white"
                          title="点击填入候选"
                        >
                          {c.title}
                          {c.year ? ` (${c.year})` : ""} · {c.tmdbType === "tv" ? "剧集" : "电影"} #{c.tmdbId}
                          {c.score != null ? ` · ${Number(c.score).toFixed(2)}` : ""}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
                <div className="flex shrink-0 flex-wrap gap-2">
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => retry(m)}
                    disabled={busyId !== null || mediaPending(m.id) || retryAllRunning}
                  >
                    {busyId === m.id || mediaPending(m.id) ? <Loader2 className="animate-spin" /> : <RotateCcw />} 重试
                  </Button>
                  <Button
                    size="sm"
                    variant="gradient"
                    onClick={() => openRematch(m)}
                    disabled={busyId !== null || mediaPending(m.id) || retryAllRunning}
                  >
                    <Wand2 /> 手动匹配
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    className="text-rose-600 hover:bg-rose-50/70"
                    onClick={() => setDeleteTarget(m)}
                    disabled={busyId !== null || mediaPending(m.id) || retryAllRunning}
                  >
                    <Trash2 /> 删除
                  </Button>
                </div>
              </div>
            </Card>
          ))}
        </div>
      )}

      {totalPages > 1 && (
        <div className="flex items-center justify-center gap-3">
          <Button variant="outline" size="sm" disabled={page <= 1} onClick={() => setPage((p) => p - 1)}>
            上一页
          </Button>
          <span className="text-xs text-slate-500">
            第 {page} / {totalPages} 页
          </span>
          <Button variant="outline" size="sm" disabled={page >= totalPages} onClick={() => setPage((p) => p + 1)}>
            下一页
          </Button>
        </div>
      )}

      <DeleteConfirmDialog
        open={deleteTarget !== null}
        onOpenChange={(o) => !o && setDeleteTarget(null)}
        title="删除失败项"
        targetName={deleteTarget?.name || ""}
        description="默认仅删除 Gymedia 中的失败记录，云盘文件保留。"
        deleteFilesLabel="同时删除云盘上的文件及关联字幕"
        onConfirm={async (del) => {
          if (!deleteTarget) return;
          const target = deleteTarget;
          const r = await api<{ job: Job }>(`/api/media/${target.id}?deleteFiles=${del ? "true" : "false"}`, {
            method: "DELETE",
          });
          trackJob(r.job);
          setItems((prev) => prev.filter((x) => x.id !== target.id));
          setTotal((t) => Math.max(0, t - 1));
        }}
      />

      <RematchDialog
        media={rematchMedia}
        initialCandidate={rematchCandidate}
        open={rematchMedia !== null}
        onOpenChange={(o) => {
          if (!o) {
            setRematchMedia(null);
            setRematchCandidate(null);
          }
        }}
        onDone={() => {
          setRematchMedia(null);
          setRematchCandidate(null);
        }}
      />
    </div>
  );
}
