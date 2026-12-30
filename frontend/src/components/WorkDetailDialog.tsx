import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Loader2, EyeOff, RotateCcw, AlertTriangle, CheckCircle2, Clock, FileVideo, ListChecks, Wand2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { isJobFinal, useJobs } from "@/lib/jobs";
import { KIND_LABEL, cn, formatBytes, formatTime, workCloudPath } from "@/lib/utils";
import type { Job, MediaFile, WorkDetail, WorkItem } from "@/lib/types";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Poster } from "@/components/Poster";
import { RematchDialog } from "@/components/RematchDialog";
import { Loading } from "@/components/Loading";

function seasonLabel(n: number) {
  return n === 0 ? "特别篇 S00" : `第 ${n} 季`;
}

function ItemStatus({ item }: { item: WorkItem }) {
  if (item.present)
    return (
      <Badge variant="success">
        <CheckCircle2 className="h-3 w-3" /> 已就绪
      </Badge>
    );
  if (item.ignored)
    return (
      <Badge variant="outline">
        <EyeOff className="h-3 w-3" /> 已忽略
      </Badge>
    );
  if (!item.released)
    return (
      <Badge variant="info">
        <Clock className="h-3 w-3" /> 未播出/未上映
      </Badge>
    );
  return (
    <Badge variant="danger">
      <AlertTriangle className="h-3 w-3" /> 缺失
    </Badge>
  );
}

export function WorkDetailDialog({
  workId,
  open,
  onOpenChange,
  onChanged,
  allowConfirm,
  allowIgnore,
}: {
  workId: number | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onChanged: () => void;
  allowConfirm?: boolean;
  allowIgnore?: boolean;
}) {
  const [detail, setDetail] = useState<WorkDetail | null>(null);
  const [loading, setLoading] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [rematchMedia, setRematchMedia] = useState<MediaFile | null>(null);
  const [tab, setTab] = useState<"files" | "items">("files");
  const loadSeq = useRef(0);
  const { jobs, trackJob } = useJobs();

  const load = useCallback(async (silent = false) => {
    if (!workId) return;
    const seq = ++loadSeq.current;
    if (!silent) setLoading(true);
    try {
      const d = await api<WorkDetail>(`/api/works/${workId}`);
      if (seq !== loadSeq.current) return;
      setDetail(d);
      // 不完整作品默认先看缺失条目，其余默认先看文件
      if (!silent) setTab(d.status === "incomplete" ? "items" : "files");
    } catch (e: any) {
      if (seq === loadSeq.current && !silent) toast.error(e.message || "读取作品详情失败");
    } finally {
      if (seq === loadSeq.current && !silent) setLoading(false);
    }
  }, [workId]);

  useEffect(() => {
    if (open && workId) {
      setDetail(null);
      load();
    }
    return () => {
      loadSeq.current += 1;
    };
  }, [open, workId, load]);

  useAppEvents((ev) => {
    if (!open || !workId) return;
    if (ev.type === "resync") {
      load(true);
      onChanged();
      return;
    }
    if (ev.type === "job" && isJobFinal(ev.payload) && ev.payload.meta?.workId === workId) {
      load(true);
      onChanged();
    }
  });

  const itemPending = (itemId: number) =>
    busyKey === `item-${itemId}` ||
    jobs.some((j) => j.status === "running" && j.kind === "ignore_item" && j.meta?.itemId === itemId);
  const seasonPending = (season: number) =>
    busyKey === `season-${season}` ||
    jobs.some(
      (j) =>
        j.status === "running" &&
        j.kind === "ignore_season" &&
        j.meta?.workId === workId &&
        j.meta?.season === season,
    );
  const confirmPending =
    busyKey === "confirm" ||
    jobs.some((j) => j.status === "running" && j.kind === "confirm_work" && j.meta?.workId === workId);

  const grouped = useMemo(() => {
    if (!detail) return [];
    if (detail.kind !== "tv") return [];
    const map = new Map<number, WorkItem[]>();
    for (const it of detail.items) {
      const s = it.seasonNumber ?? 0;
      if (!map.has(s)) map.set(s, []);
      map.get(s)!.push(it);
    }
    return Array.from(map.entries()).sort((a, b) => a[0] - b[0]);
  }, [detail]);

  const toggleItem = async (item: WorkItem) => {
    if (!detail) return;
    const nextIgnored = !item.ignored;
    setBusyKey(`item-${item.id}`);
    // 立即乐观更新忽略状态，后台完成后由 SSE 任务事件校准
    setDetail((d) =>
      d ? { ...d, items: d.items.map((x) => (x.id === item.id ? { ...x, ignored: nextIgnored } : x)) } : d,
    );
    try {
      const r = await api<{ job: Job }>(`/api/works/${detail.id}/items/${item.id}/ignore`, {
        method: "POST",
        body: { ignored: nextIgnored },
      });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "操作失败");
      load(true);
    } finally {
      setBusyKey(null);
    }
  };

  const toggleSeason = async (season: number, ignored: boolean) => {
    if (!detail) return;
    setBusyKey(`season-${season}`);
    setDetail((d) =>
      d
        ? {
            ...d,
            items: d.items.map((x) =>
              x.seasonNumber === season && !x.present ? { ...x, ignored } : x,
            ),
          }
        : d,
    );
    try {
      const r = await api<{ job: Job }>(`/api/works/${detail.id}/seasons/${season}/ignore`, {
        method: "POST",
        body: { ignored },
      });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "操作失败");
      load(true);
    } finally {
      setBusyKey(null);
    }
  };

  const confirm = async () => {
    if (!detail || confirmPending) return;
    setBusyKey("confirm");
    try {
      const r = await api<{ job: Job }>(`/api/works/${detail.id}/confirm`, { method: "POST" });
      trackJob(r.job);
      onOpenChange(false);
    } catch (e: any) {
      toast.error(e.message || "确认入库失败");
    } finally {
      setBusyKey(null);
    }
  };

  const renderItem = (it: WorkItem) => {
    const ignoreTargetable = allowIgnore && detail && detail.status !== "library";
    return (
      <div
        key={it.id}
        className={cn(
          "flex items-center gap-2.5 rounded-xl border border-white/60 bg-white/50 px-3 py-2 text-sm sm:gap-3",
          it.present && "bg-emerald-50/60",
          !it.present && it.released && !it.ignored && "bg-rose-50/60",
        )}
      >
        <div className="w-[70px] shrink-0 font-mono text-[11px] text-slate-500 sm:text-xs">
          {it.kind === "episode"
            ? `S${String(it.seasonNumber ?? 0).padStart(2, "0")}E${String(it.episodeNumber ?? 0).padStart(2, "0")}`
            : `#${it.tmdbId ?? ""}`}
        </div>
        <div className="min-w-0 flex-1">
          <div className="truncate font-medium text-slate-800">{it.title}</div>
          {it.airDate && <div className="text-[11px] text-slate-400">{it.airDate}</div>}
        </div>
        <ItemStatus item={it} />
        {ignoreTargetable && !it.present && (() => {
          const pending = itemPending(it.id);
          return (
            <Button
              size="sm"
              variant={it.ignored ? "outline" : "ghost"}
              disabled={pending}
              onClick={() => toggleItem(it)}
              title={it.ignored ? "取消忽略" : "忽略此条目"}
            >
              {pending ? (
                <Loader2 className="animate-spin" />
              ) : it.ignored ? (
                <RotateCcw />
              ) : (
                <EyeOff />
              )}
              <span className="hidden sm:inline">{it.ignored ? "取消忽略" : "忽略"}</span>
            </Button>
          );
        })()}
      </div>
    );
  };

  const files = detail?.files || [];

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent className="flex max-h-[88vh] w-[calc(100vw-2rem)] max-w-3xl flex-col gap-0 overflow-hidden p-0">
          {loading && !detail ? (
            <Loading className="h-72" />
          ) : !detail ? (
            <div className="py-16 text-center text-sm text-slate-400">无法加载作品详情</div>
          ) : (
            <>
              {/* 头部：固定不滚动 */}
              <DialogHeader className="shrink-0 space-y-0 border-b border-white/60 bg-gradient-to-br from-white/70 via-white/45 to-indigo-50/50 px-5 pb-4 pt-5 sm:px-6">
                <div className="flex gap-3 pr-9 sm:gap-4">
                  <Poster
                    path={detail.posterPath}
                    alt={detail.title}
                    className="h-28 w-[76px] shrink-0 rounded-2xl shadow-md sm:h-36 sm:w-24"
                    size="w185"
                  />
                  <div className="min-w-0 flex-1">
                    <DialogTitle className="line-clamp-2 text-lg sm:text-xl">
                      {detail.title}
                      {detail.year ? <span className="ml-1 font-normal text-slate-500">({detail.year})</span> : null}
                    </DialogTitle>
                    <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                      <Badge variant="info">{KIND_LABEL[detail.kind] || detail.kind}</Badge>
                      <Badge variant="secondary">TMDB {detail.tmdbId}</Badge>
                      <Badge variant={detail.stats.complete ? "success" : "danger"}>
                        {detail.stats.complete ? "完整" : `缺 ${detail.stats.missing} 项`}
                      </Badge>
                    </div>
                    <DialogDescription className="mt-1.5 line-clamp-2 text-xs sm:text-sm">
                      {detail.overview || "暂无简介"}
                    </DialogDescription>
                    <div className="mt-1.5 truncate text-[11px] text-slate-500 sm:text-xs">
                      目录：
                      <span className="font-mono">
                        {workCloudPath(detail.kind, detail.category, detail.folderName)}
                      </span>{" "}
                      · 更新于 {formatTime(detail.updatedAt)}
                    </div>
                  </div>
                </div>
              </DialogHeader>

              {/* 主体：内部滚动 */}
              <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4 [scrollbar-width:thin] [&::-webkit-scrollbar-thumb]:rounded-full [&::-webkit-scrollbar-thumb]:bg-slate-300/70 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar]:w-1.5 sm:px-6">
                {detail.needsAttention && detail.attentionNote && (
                  <div className="flex items-start gap-2 rounded-2xl border border-amber-200/80 bg-amber-50/80 px-4 py-3 text-sm text-amber-800">
                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                    <div className="min-w-0">
                      <div className="font-medium">TMDB 内容有更新</div>
                      <div className="break-words text-xs opacity-90">{detail.attentionNote}</div>
                    </div>
                  </div>
                )}

                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                  {[
                    { label: "已就绪", value: `${detail.stats.present}/${detail.stats.required}`, tone: "text-emerald-600" },
                    { label: "缺失", value: detail.stats.missing, tone: "text-rose-600" },
                    { label: "已忽略", value: detail.stats.ignored, tone: "text-slate-600" },
                    { label: "未播出/未上映", value: detail.stats.unreleased, tone: "text-sky-600" },
                  ].map((s) => (
                    <div key={s.label} className="rounded-2xl border border-white/60 bg-white/50 px-3 py-2">
                      <div className="text-[11px] text-slate-500">{s.label}</div>
                      <div className={cn("text-base font-semibold sm:text-lg", s.tone)}>{s.value}</div>
                    </div>
                  ))}
                </div>

                {/* 文件 / 条目 切换 */}
                <div className="flex items-center justify-between gap-2">
                  <div className="flex w-fit items-center gap-1 rounded-2xl border border-white/60 bg-white/45 p-1">
                    <button
                      type="button"
                      onClick={() => setTab("files")}
                      className={cn(
                        "flex items-center gap-1.5 rounded-xl px-3 py-1.5 text-xs font-medium transition sm:text-sm",
                        tab === "files" ? "bg-white text-slate-900 shadow-sm" : "text-slate-500 hover:text-slate-800",
                      )}
                    >
                      <FileVideo className="h-4 w-4" /> 文件
                      <span className="text-[11px] text-slate-400">{files.length}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setTab("items")}
                      className={cn(
                        "flex items-center gap-1.5 rounded-xl px-3 py-1.5 text-xs font-medium transition sm:text-sm",
                        tab === "items" ? "bg-white text-slate-900 shadow-sm" : "text-slate-500 hover:text-slate-800",
                      )}
                    >
                      <ListChecks className="h-4 w-4" /> 条目
                      <span className="text-[11px] text-slate-400">{detail.items.length}</span>
                    </button>
                  </div>
                </div>

                {tab === "files" ? (
                  files.length === 0 ? (
                    <div className="py-10 text-center text-sm text-slate-400">暂无文件</div>
                  ) : (
                    <div className="divide-y divide-white/60 overflow-hidden rounded-2xl border border-white/60 bg-white/45">
                      {files.map((f, idx) => (
                        <div key={f.id} className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center">
                          <div className="min-w-0 flex-1">
                            <div className="flex items-start gap-2">
                              <span className="mt-0.5 shrink-0 font-mono text-[11px] text-slate-400">
                                #{String(idx + 1).padStart(2, "0")}
                              </span>
                              <span className="break-all font-mono text-xs font-medium leading-relaxed text-slate-900">
                                {f.renamedName || f.name}
                              </span>
                            </div>
                            <div className="mt-1 flex items-start gap-2 pl-[26px]">
                              <span className="shrink-0 text-[10px] font-medium text-slate-400">原始</span>
                              <span className="break-all font-mono text-[11px] leading-relaxed text-slate-500">
                                {f.originalName || "—"}
                              </span>
                            </div>
                            <div className="mt-1 pl-[26px] text-[11px] text-slate-400">
                              {formatBytes(f.size)} ·{" "}
                              {f.tmdbType === "tv" ? "剧集" : f.tmdbType === "movie" ? "电影" : "—"} {f.tmdbId ?? "—"}
                              {f.seasonNumber != null
                                ? ` · S${String(f.seasonNumber).padStart(2, "0")}E${String(f.episodeNumber ?? 0).padStart(2, "0")}`
                                : ""}
                            </div>
                          </div>
                          <Button
                            size="sm"
                            variant="outline"
                            className="self-start sm:self-center"
                            onClick={() => setRematchMedia(f)}
                          >
                            <Wand2 /> 重匹配
                          </Button>
                        </div>
                      ))}
                    </div>
                  )
                ) : (
                  <div className="space-y-3">
                    {detail.kind === "tv" ? (
                      grouped.map(([season, items]) => {
                        const missing = items.filter((i) => i.released && !i.ignored && !i.present);
                        const ignoredMissing = items.filter((i) => i.ignored && !i.present);
                        const showSeasonActions =
                          allowIgnore && detail.status !== "library" && (missing.length > 0 || ignoredMissing.length > 0);
                        return (
                          <div key={season} className="glass-soft p-3">
                            <div className="mb-2 flex flex-wrap items-center gap-2 px-1">
                              <span className="text-sm font-semibold text-slate-800">{seasonLabel(season)}</span>
                              <span className="text-xs text-slate-500">
                                已有 {items.filter((i) => i.present).length} /{" "}
                                {items.filter((i) => i.released && !i.ignored).length || 0}
                              </span>
                              {missing.length > 0 && <Badge variant="danger">缺 {missing.length} 集</Badge>}
                              <div className="ml-auto flex flex-wrap gap-1.5">
                                {showSeasonActions && missing.length > 0 && (
                                  <Button
                                    size="sm"
                                    variant="outline"
                                    disabled={seasonPending(season)}
                                    onClick={() => toggleSeason(season, true)}
                                  >
                                    {seasonPending(season) ? <Loader2 className="animate-spin" /> : <EyeOff />}
                                    忽略本季缺失
                                  </Button>
                                )}
                                {showSeasonActions && ignoredMissing.length > 0 && (
                                  <Button
                                    size="sm"
                                    variant="ghost"
                                    disabled={seasonPending(season)}
                                    onClick={() => toggleSeason(season, false)}
                                  >
                                    <RotateCcw /> 取消忽略本季
                                  </Button>
                                )}
                              </div>
                            </div>
                            <div className="grid grid-cols-1 gap-1.5">{items.map(renderItem)}</div>
                          </div>
                        );
                      })
                    ) : (
                      <div className="glass-soft grid grid-cols-1 gap-1.5 p-3">{detail.items.map(renderItem)}</div>
                    )}
                  </div>
                )}
              </div>

              {/* 底部操作栏：固定不滚动 */}
              <div className="flex shrink-0 items-center justify-end gap-2 border-t border-white/60 bg-white/50 px-5 py-3.5 sm:px-6">
                <Button variant="ghost" onClick={() => onOpenChange(false)}>
                  关闭
                </Button>
                {allowConfirm && detail.status === "staged" && (
                  <Button variant="gradient" onClick={confirm} disabled={confirmPending}>
                    {confirmPending ? <Loader2 className="animate-spin" /> : <Check />}
                    确认入库
                  </Button>
                )}
              </div>
            </>
          )}
        </DialogContent>
      </Dialog>
      <RematchDialog
        media={rematchMedia}
        open={rematchMedia !== null}
        onOpenChange={(o) => !o && setRematchMedia(null)}
        onDone={() => {
          setRematchMedia(null);
          // 重匹配在后台执行，关闭详情；完成后由 SSE job 事件刷新列表
          onOpenChange(false);
        }}
      />
    </>
  );
}
