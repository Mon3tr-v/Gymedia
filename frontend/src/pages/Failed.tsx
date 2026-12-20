import { useCallback, useEffect, useState } from "react";
import { Loader2, RefreshCw, RotateCcw, SearchCheck, Trash2, TriangleAlert, Wand2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { formatBytes, formatTime } from "@/lib/utils";
import type { MediaFile } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { DeleteConfirmDialog } from "@/components/DeleteConfirmDialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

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

interface RetryBatchProgress {
  running: boolean;
  total: number;
  processed: number;
  succeeded: number;
  failed: number;
  current?: string;
  startedAt?: string;
  finishedAt?: string;
}

export default function Failed() {
  const [items, setItems] = useState<MediaFile[]>([]);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState<number | null>(null);
  const [batch, setBatch] = useState<RetryBatchProgress | null>(null);
  const [startingBatch, setStartingBatch] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<MediaFile | null>(null);
  const batchRunning = !!batch?.running;

  const [target, setTarget] = useState<MediaFile | null>(null);
  const [tmdbType, setTmdbType] = useState("movie");
  const [tmdbId, setTmdbId] = useState("");
  const [season, setSeason] = useState("");
  const [episode, setEpisode] = useState("");

  const load = useCallback(async (p = page, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ items: MediaFile[]; total: number }>(`/api/media?status=failed&page=${p}&pageSize=20`);
      setItems(r.items || []);
      setTotal(r.total || 0);
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载失败文件列表出错");
    } finally {
      if (!silent) setLoading(false);
    }
  }, [page]);

  useEffect(() => {
    load(page);
  }, [load, page]);

  // 进入页面时同步「全部重试」任务状态（若后台正在重试，恢复按钮进度与轮询）
  useEffect(() => {
    let alive = true;
    api<{ retry: RetryBatchProgress }>("/api/media/retry-failed")
      .then((r) => {
        if (alive && r.retry) setBatch(r.retry);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  // 全部重试运行中：轮询进度并静默刷新失败列表（卡片处理完即从列表消失）
  useEffect(() => {
    if (!batchRunning) return;
    let cancelled = false;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const r = await api<{ retry: RetryBatchProgress }>("/api/media/retry-failed");
        if (cancelled) return;
        const next = r.retry;
        setBatch(next);
        if (next.running) {
          timer = window.setTimeout(poll, 800);
        } else {
          if (next.failed > 0) {
            toast.error(`全部重试完成：成功 ${next.succeeded} 个，仍失败 ${next.failed} 个`);
          } else {
            toast.success(`全部重试成功：${next.succeeded} 个`);
          }
          await load(page, true);
        }
      } catch {
        if (!cancelled) timer = window.setTimeout(poll, 1500);
      }
    };
    timer = window.setTimeout(poll, 400);
    const listTicker = window.setInterval(() => {
      load(page, true);
    }, 1500);
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
      window.clearInterval(listTicker);
    };
  }, [batchRunning, load, page]);

  const retryAll = async () => {
    if (batchRunning || startingBatch || total === 0) return;
    setStartingBatch(true);
    try {
      const r = await api<{ retry: RetryBatchProgress }>("/api/media/retry-failed", { method: "POST" });
      setBatch(r.retry);
      toast(`开始重试全部 ${r.retry.total} 个失败项…`);
    } catch (e: any) {
      toast.error(e.message || "启动全部重试失败");
    } finally {
      setStartingBatch(false);
    }
  };

  const retry = async (m: MediaFile) => {
    setBusyId(m.id);
    try {
      const r = await api<{ item: MediaFile }>(`/api/media/${m.id}/retry`, { method: "POST" });
      if (r.item.status === "failed") toast.error(`重试仍然失败：${r.item.failureReason || "未知原因"}`);
      else toast.success(`《${m.name}》处理成功`);
      load(page);
    } catch (e: any) {
      toast.error(e.message || "重试失败");
    } finally {
      setBusyId(null);
    }
  };

  const openRematch = (m: MediaFile) => {
    setTarget(m);
    setTmdbType(m.tmdbType === "tv" ? "tv" : "movie");
    setTmdbId(m.tmdbId ? String(m.tmdbId) : "");
    setSeason(m.seasonNumber ? String(m.seasonNumber) : m.parsed?.season ? String(m.parsed.season) : "");
    setEpisode(m.episodeNumber ? String(m.episodeNumber) : m.parsed?.episode ? String(m.parsed.episode) : "");
  };

  const submitRematch = async () => {
    if (!target) return;
    const idNum = Number(tmdbId);
    if (!tmdbId.trim() || !Number.isInteger(idNum) || idNum <= 0) {
      toast.error("请输入有效的 TMDB ID（纯数字）");
      return;
    }
    if (tmdbType === "tv" && (!episode || Number.isNaN(Number(episode)))) {
      toast.error("剧集需要填写集号（如文件名本身可解析出集号可留空）");
    }
    setBusyId(target.id);
    try {
      const r = await api<{ item: MediaFile }>(`/api/media/${target.id}/rematch`, {
        method: "POST",
        body: {
          tmdbType,
          tmdbId: idNum,
          season: season.trim() ? Number(season) : null,
          episode: episode.trim() ? Number(episode) : null,
        },
      });
      if (r.item.status === "failed") {
        toast.error(`重新匹配失败：${r.item.failureReason || "未知原因"}`);
      } else {
        toast.success(`《${target.name}》已重新处理并归位`);
        setTarget(null);
      }
      load(page);
    } catch (e: any) {
      toast.error(e.message || "重新匹配失败");
    } finally {
      setBusyId(null);
    }
  };

  const totalPages = Math.max(1, Math.ceil(total / 20));

  return (
    <div className="space-y-6">
      <Card className="flex flex-col gap-3 p-6 sm:flex-row sm:items-center">
        <div className="flex-1">
          <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
            <TriangleAlert className="h-5 w-5 text-rose-500" /> 失败项
            <span className="rounded-full bg-rose-100/80 px-2 py-0.5 text-xs font-medium text-rose-700">{total} 个</span>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="gradient"
            onClick={retryAll}
            disabled={batchRunning || startingBatch || loading || total === 0}
            title={batchRunning && batch?.current ? `正在重试：${batch.current}` : undefined}
          >
            {batchRunning || startingBatch ? <Loader2 className="animate-spin" /> : <RotateCcw />}
            {batchRunning && batch
              ? `重试中 ${batch.processed}/${batch.total}`
              : startingBatch
                ? "正在开始…"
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
        <div className="grid gap-6">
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
                  <div className="mt-1.5 text-sm leading-relaxed text-rose-700">{m.failureReason || "未知原因"}</div>
                  <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-[11px] text-slate-400">
                    <span>{formatBytes(m.size)}</span>
                    <span>原路径：{m.cloudPath || m.name}</span>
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
                          onClick={() => {
                            openRematch(m);
                            setTmdbType(c.tmdbType === "tv" ? "tv" : "movie");
                            setTmdbId(String(c.tmdbId));
                          }}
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
                    disabled={busyId === m.id || batchRunning}
                  >
                    {busyId === m.id ? <Loader2 className="animate-spin" /> : <RotateCcw />} 重试
                  </Button>
                  <Button
                    size="sm"
                    variant="gradient"
                    onClick={() => openRematch(m)}
                    disabled={busyId === m.id || batchRunning}
                  >
                    <Wand2 /> 手动匹配
                  </Button>
                  <Button
                    size="sm"
                    variant="outline"
                    className="text-rose-600 hover:bg-rose-50/70"
                    onClick={() => setDeleteTarget(m)}
                    disabled={busyId === m.id || batchRunning}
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
          await api(`/api/media/${deleteTarget.id}?deleteFiles=${del ? "true" : "false"}`, { method: "DELETE" });
          toast.success(del ? "已删除失败项（含云盘文件）" : "已删除失败项");
          await load(page, true);
        }}
      />

      <Dialog open={target !== null} onOpenChange={(o) => !o && setTarget(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>手动匹配 TMDB</DialogTitle>
            <DialogDescription className="break-all">
              {target?.name}
            </DialogDescription>
          </DialogHeader>
          <div className="grid gap-4">
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-2">
                <Label>TMDB 类型</Label>
                <Select value={tmdbType} onValueChange={setTmdbType}>
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="movie">电影（movie）</SelectItem>
                    <SelectItem value="tv">剧集（tv）</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-2">
                <Label>TMDB ID</Label>
                <Input
                  value={tmdbId}
                  onChange={(e) => setTmdbId(e.target.value)}
                  placeholder="例如 1726"
                  inputMode="numeric"
                />
              </div>
            </div>
            {tmdbType === "tv" && (
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-2">
                  <Label>季号</Label>
                  <Input value={season} onChange={(e) => setSeason(e.target.value)} placeholder="1" inputMode="numeric" />
                </div>
                <div className="space-y-2">
                  <Label>集号</Label>
                  <Input value={episode} onChange={(e) => setEpisode(e.target.value)} placeholder="1" inputMode="numeric" />
                </div>
              </div>
            )}
          </div>
          <DialogFooter>
            <Button variant="ghost" onClick={() => setTarget(null)}>
              取消
            </Button>
            <Button variant="gradient" onClick={submitRematch} disabled={target !== null && busyId === target.id}>
              {target !== null && busyId === target.id ? <Loader2 className="animate-spin" /> : <Wand2 />}
              重新处理
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
