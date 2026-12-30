import { memo, useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FileJson,
  FlaskConical,
  FolderOpen,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  Trash2,
  Upload,
  X,
  Zap,
} from "lucide-react";
import { toast } from "sonner";
import { api, apiBlob, uploadJsonFile } from "@/lib/api";
import type { DirRef } from "@/lib/types";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Loading } from "@/components/Loading";
import { DirectoryPicker } from "@/components/DirectoryPicker";
import { Progress } from "@/components/ui/progress";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

interface Job {
  id: number;
  kind: "import" | "export" | string;
  status: string;
  sample: boolean;
  sourceName: string;
  targetDirId: string;
  targetDirPath: string;
  totalFiles: number;
  totalBytes: number;
  processed: number;
  successCount: number;
  missCount: number;
  skipCount: number;
  failCount: number;
  message: string;
  options: Record<string, any>;
  result: Record<string, any> | null;
  createdAt: string;
  updatedAt: string;
  finishedAt: string | null;
}

interface Preview {
  uploadId?: string;
  validFiles: number;
  skippedFiles: number;
  totalFiles: number;
  totalBytes: number;
  formattedSize: string;
  dirCount: number;
  usesBase62Etags: boolean;
  gcidFiles?: number;
  copyEligibleFiles?: number;
  commonPath: string;
  declaredFiles: number | null;
  declaredSize: number | null;
  skippedSamples: { path: string; error: string }[];
}

interface ProblemItem {
  id: number;
  seq: number;
  relPath: string;
  status: string;
  error: string;
}

const STATUS_META: Record<string, { label: string; cls: string }> = {
  pending: { label: "等待中", cls: "bg-slate-100 text-slate-600" },
  running: { label: "进行中", cls: "bg-indigo-100 text-indigo-700" },
  paused: { label: "已暂停", cls: "bg-amber-100 text-amber-700" },
  completed: { label: "已完成", cls: "bg-emerald-100 text-emerald-700" },
  canceled: { label: "已取消", cls: "bg-slate-100 text-slate-500" },
  failed: { label: "失败", cls: "bg-rose-100 text-rose-700" },
};

const ITEM_STATUS_LABEL: Record<string, string> = {
  pending: "待处理",
  ok: "成功",
  miss: "未命中",
  skipped: "跳过",
  forbidden: "违禁词",
  dir_failed: "目录失败",
  failed: "失败",
};

function formatTime(s?: string | null): string {
  if (!s) return "";
  const d = new Date(s);
  if (Number.isNaN(d.getTime())) return "";
  return `${d.getMonth() + 1}/${d.getDate()} ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB", "PB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(2)} ${units[i]}`;
}

function jobEqual(a: Job, b: Job): boolean {
  if (a === b) return true;
  return (
    a.status === b.status &&
    a.processed === b.processed &&
    a.totalFiles === b.totalFiles &&
    a.successCount === b.successCount &&
    a.missCount === b.missCount &&
    a.skipCount === b.skipCount &&
    a.failCount === b.failCount &&
    a.message === b.message &&
    a.updatedAt === b.updatedAt &&
    JSON.stringify(a.options) === JSON.stringify(b.options) &&
    JSON.stringify(a.result) === JSON.stringify(b.result)
  );
}

// ---------- 问题项列表（独立请求/刷新，不随进度整页刷新） ----------

const ProblemList = memo(function ProblemList({
  jobId,
  running,
  refreshKey,
}: {
  jobId: number;
  running: boolean;
  refreshKey: string;
}) {
  const PROBLEM_PAGE_SIZE = 100;
  const [items, setItems] = useState<ProblemItem[]>([]);
  const [total, setTotal] = useState(0);
  const [pages, setPages] = useState(1);
  const [loading, setLoading] = useState(true);
  const [moreLoading, setMoreLoading] = useState(false);
  const lastKey = useRef<string>("");
  const pagesRef = useRef(1);

  const load = useCallback(
    async (silent: boolean) => {
      const count = pagesRef.current;
      if (!silent) setLoading(true);
      try {
        const results = await Promise.all(
          Array.from({ length: count }, (_, idx) =>
            api<{ total: number; items: ProblemItem[] }>(
              `/api/miaochuan/jobs/${jobId}/items?status=problem&page=${idx + 1}&pageSize=${PROBLEM_PAGE_SIZE}`,
            ),
          ),
        );
        const seen = new Set<number>();
        const next = results
          .flatMap((r) => r.items || [])
          .filter((it) => {
            if (seen.has(it.id)) return false;
            seen.add(it.id);
            return true;
          });
        setItems((prev) => {
          if (prev.length === next.length && prev.every((p, i) => p.id === next[i].id && p.status === next[i].status)) {
            return prev;
          }
          return next;
        });
        setTotal((prev) => (prev === (results[0]?.total ?? 0) ? prev : results[0]?.total ?? 0));
      } catch {
        // 忽略静默刷新失败
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [jobId],
  );

  useEffect(() => {
    lastKey.current = "";
    pagesRef.current = 1;
    setPages(1);
    setItems([]);
    setTotal(0);
    load(false);
  }, [load]);

  useEffect(() => {
    if (lastKey.current && lastKey.current !== refreshKey) {
      load(true);
    }
    lastKey.current = refreshKey;
  }, [refreshKey, load]);

  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => load(true), 5000);
    return () => window.clearInterval(timer);
  }, [running, load]);

  const loadMore = async () => {
    if (moreLoading) return;
    setMoreLoading(true);
    const nextPage = pagesRef.current + 1;
    try {
      const r = await api<{ total: number; items: ProblemItem[] }>(
        `/api/miaochuan/jobs/${jobId}/items?status=problem&page=${nextPage}&pageSize=${PROBLEM_PAGE_SIZE}`,
      );
      pagesRef.current = nextPage;
      setPages(nextPage);
      setItems((prev) => {
        const seen = new Set(prev.map((x) => x.id));
        return [...prev, ...(r.items || []).filter((x) => !seen.has(x.id))];
      });
      setTotal(r.total ?? 0);
    } catch {
      // 下次点击重试
    } finally {
      setMoreLoading(false);
    }
  };

  if (loading) return <div className="text-xs text-slate-400">加载问题项…</div>;
  if (total === 0) {
    return (
      <div className="flex items-center gap-1.5 text-xs text-slate-400">
        <CheckCircle2 className="h-3.5 w-3.5" /> 没有问题项
      </div>
    );
  }
  return (
    <>
      <div className="flex items-center justify-between text-xs text-slate-500">
        <span>问题项 {total}</span>
        <span>
          已加载 {items.length}/{total} 条（{pages} 页）
        </span>
      </div>
      <div className="max-h-64 space-y-1 overflow-y-auto pr-1">
        {items.map((it) => (
          <div key={it.id} className="flex items-start gap-2 rounded-xl bg-white/50 px-3 py-1.5 text-xs">
            <span className="shrink-0 rounded-md bg-slate-100 px-1.5 py-0.5 text-[10px] text-slate-600">
              {ITEM_STATUS_LABEL[it.status] || it.status}
            </span>
            <div className="min-w-0 flex-1">
              <div className="truncate text-slate-700" title={it.relPath}>
                {it.relPath}
              </div>
              {it.error && <div className="break-all text-slate-500">{it.error}</div>}
            </div>
          </div>
        ))}
      </div>
      {items.length < total && (
        <button
          type="button"
          onClick={loadMore}
          disabled={moreLoading}
          className="mt-2 w-full rounded-xl border border-white/70 bg-white/50 px-3 py-1.5 text-xs font-medium text-indigo-600 transition hover:bg-white disabled:opacity-50"
        >
          {moreLoading ? "加载中…" : `加载更多（剩余 ${total - items.length} 条）`}
        </button>
      )}
    </>
  );
});

// ---------- 单个任务行（memo，未变化不重渲染） ----------

type JobAction = "pause" | "resume" | "cancel" | "cleanup-sample";

interface JobRowProps {
  job: Job;
  expanded: boolean;
  busy: boolean;
  onToggle: (id: number) => void;
  onAction: (id: number, action: JobAction, okMsg: string) => void;
  onDelete: (id: number) => void;
  onDownload: (job: Job) => void;
}

const JobRow = memo(function JobRow({ job, expanded, busy, onToggle, onAction, onDelete, onDownload }: JobRowProps) {
  const meta = STATUS_META[job.status] || { label: job.status, cls: "bg-slate-100 text-slate-600" };
  const total = Math.max(1, job.totalFiles);
  const percent = Math.min(100, Math.round((job.processed / total) * 100));
  const title =
    job.kind === "export" ? `提取 JSON #${job.id}` : job.sample ? `抽样试跑 #${job.id}` : `导入秒传 #${job.id}`;
  const isRunning = job.status === "running" || job.status === "pending";
  const canResume = job.kind === "import" && ["paused", "canceled", "failed"].includes(job.status);
  const canCleanup =
    job.kind === "import" &&
    job.sample &&
    !isRunning &&
    !!job.options?.sampleRootDirId &&
    !job.options?.sampleCleaned;
  const targetLabel = job.kind === "export" ? job.targetDirPath || job.sourceName : job.targetDirPath || job.targetDirId;

  return (
    <div
      className={cn(
        "rounded-2xl border border-white/60 bg-white/45 p-4 transition",
        expanded && "border-indigo-300/70 bg-white/75 shadow-sm",
      )}
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <button type="button" className="min-w-0 flex-1 text-left" onClick={() => onToggle(job.id)}>
          <div className="flex flex-wrap items-center gap-2">
            {job.kind === "export" ? (
              <FileJson className="h-4 w-4 text-indigo-500" />
            ) : job.sample ? (
              <FlaskConical className="h-4 w-4 text-indigo-500" />
            ) : (
              <Upload className="h-4 w-4 text-indigo-500" />
            )}
            <span className="text-sm font-semibold text-slate-900">{title}</span>
            <span className={cn("rounded-full px-2 py-0.5 text-[11px] font-medium", meta.cls)}>{meta.label}</span>
          </div>
          <div className="mt-1 truncate text-xs text-slate-500" title={targetLabel}>
            {job.kind === "export" ? "来源" : "存放"}：{targetLabel || "—"} · {formatTime(job.createdAt)}
          </div>

          {job.kind === "import" && (
            <>
              <div className="mt-2 flex items-center justify-between text-xs text-slate-500">
                <span>
                  {job.processed}/{job.totalFiles}
                </span>
                <span>{percent}%</span>
              </div>
              <Progress value={percent} className="mt-1.5" />
              <div className="mt-1.5 flex flex-wrap gap-x-3 gap-y-1 text-xs">
                <span className="text-emerald-600">成功 {job.successCount}</span>
                <span className="text-amber-600">未命中 {job.missCount}</span>
                <span className="text-slate-500">跳过 {job.skipCount}</span>
                <span className="text-rose-600">失败 {job.failCount}</span>
              </div>
            </>
          )}

          {job.kind === "export" && job.totalFiles > 0 && (
            <>
              <div className="mt-2 flex items-center justify-between text-xs text-slate-500">
                <span>
                  {job.processed}/{job.totalFiles}
                </span>
                <span>{percent}%</span>
              </div>
              <Progress value={percent} className="mt-1.5" />
              {job.status === "completed" && job.result && (
                <div className="mt-1.5 text-xs text-slate-500">
                  {job.result.totalFiles} 个文件 · {job.result.formattedTotalSize || formatBytes(job.totalBytes)}
                </div>
              )}
            </>
          )}

          {job.message && <div className="mt-1.5 break-all text-xs text-slate-500">{job.message}</div>}
        </button>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {job.kind === "import" && job.status === "running" && (
            <Button size="sm" variant="outline" disabled={busy} onClick={() => onAction(job.id, "pause", "已请求暂停")}>
              <Pause /> 暂停
            </Button>
          )}
          {canResume && (
            <Button size="sm" variant="outline" disabled={busy} onClick={() => onAction(job.id, "resume", "已继续任务")}>
              <Play /> 继续
            </Button>
          )}
          {isRunning && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => onAction(job.id, "cancel", "已请求取消")}>
              <X /> 取消
            </Button>
          )}
          {canCleanup && (
            <Button
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => onAction(job.id, "cleanup-sample", "已删除试跑目录")}
            >
              <Trash2 /> 清理试跑
            </Button>
          )}
          {job.kind === "export" && job.status === "completed" && (
            <Button size="sm" variant="gradient" onClick={() => onDownload(job)}>
              <Download /> 下载 JSON
            </Button>
          )}
          {!isRunning && (
            <Button
              size="icon"
              variant="ghost"
              className="h-8 w-8"
              disabled={busy}
              onClick={() => onDelete(job.id)}
              title="删除记录"
            >
              <Trash2 className="h-3.5 w-3.5" />
            </Button>
          )}
        </div>
      </div>

      {expanded && (
        <div className="mt-3 space-y-2 border-t border-white/60 pt-3">
          {job.kind === "import" && (
            <ProblemList
              jobId={job.id}
              running={isRunning}
              refreshKey={`${job.status}:${job.missCount}:${job.skipCount}:${job.failCount}`}
            />
          )}
          {job.kind === "export" && job.result && (
            <div className="space-y-1.5 text-xs text-slate-500">
              <div>
                导出 {job.result.totalFiles} 个文件 · {job.result.formattedTotalSize}
                {job.result.skipped > 0 ? ` · 跳过 ${job.result.skipped} 个（无法获取 GCID）` : ""}
              </div>
              {Array.isArray(job.result.skippedSamples) && job.result.skippedSamples.length > 0 && (
                <div className="space-y-1 rounded-xl bg-white/50 p-2">
                  {job.result.skippedSamples.slice(0, 10).map((s: any, i: number) => (
                    <div key={i} className="flex items-start gap-1.5">
                      <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0 text-amber-500" />
                      <span className="break-all">
                        {s.path}：{s.error}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
});

// ---------- 任务记录面板：独立管理轮询与任务状态，避免整页重渲染 ----------

const JobsPanel = memo(function JobsPanel({ focusJobId }: { focusJobId: number | null }) {
  const [jobs, setJobs] = useState<Job[]>([]);
  const [loading, setLoading] = useState(true);
  const [activeJobId, setActiveJobId] = useState<number | null>(null);
  const [selectedJobId, setSelectedJobId] = useState<number | null>(null);
  const [workingId, setWorkingId] = useState<number | null>(null);

  const loadJobs = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const r = await api<{ jobs: Job[]; activeJobId: number | null }>("/api/miaochuan/jobs");
      setJobs((prev) => {
        const prevMap = new Map(prev.map((j) => [j.id, j]));
        const incoming = r.jobs || [];
        let changed = incoming.length !== prev.length;
        const next = incoming.map((nj) => {
          const old = prevMap.get(nj.id);
          if (old && jobEqual(old, nj)) return old;
          changed = true;
          return nj;
        });
        return changed ? next : prev;
      });
      setActiveJobId((prev) => (prev === (r.activeJobId ?? null) ? prev : r.activeJobId ?? null));
    } catch (e: any) {
      if (!silent) toast.error(e.message || "加载任务失败");
    } finally {
      if (!silent) setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadJobs();
  }, [loadJobs]);

  useEffect(() => {
    if (focusJobId == null) return;
    setSelectedJobId(focusJobId);
    loadJobs(true);
  }, [focusJobId, loadJobs]);

  const anyActive = jobs.some((j) => j.status === "running" || j.status === "pending");
  useEffect(() => {
    if (!anyActive) return;
    const timer = window.setInterval(() => loadJobs(true), 1500);
    return () => window.clearInterval(timer);
  }, [anyActive, loadJobs]);

  const handleToggle = useCallback((id: number) => {
    setSelectedJobId((cur) => (cur === id ? null : id));
  }, []);

  const jobAction = useCallback(
    async (id: number, action: JobAction, okMsg: string) => {
      setWorkingId(id);
      try {
        await api(`/api/miaochuan/jobs/${id}/${action}`, { method: "POST" });
        toast.success(okMsg);
        await loadJobs(true);
      } catch (e: any) {
        toast.error(e.message || "操作失败");
      } finally {
        setWorkingId(null);
      }
    },
    [loadJobs],
  );

  const deleteJob = useCallback(
    async (id: number) => {
      setWorkingId(id);
      try {
        await api(`/api/miaochuan/jobs/${id}`, { method: "DELETE" });
        toast.success("已删除任务记录");
        setSelectedJobId((cur) => (cur === id ? null : cur));
        await loadJobs(true);
      } catch (e: any) {
        toast.error(e.message || "删除失败");
      } finally {
        setWorkingId(null);
      }
    },
    [loadJobs],
  );

  const downloadExport = useCallback(async (job: Job) => {
    try {
      const { blob, headers } = await apiBlob(`/api/miaochuan/jobs/${job.id}/export`, {
        timeoutMs: 120000,
      });
      const cd = headers.get("Content-Disposition") || "";
      let filename = (job.result?.suggestedFileName as string) || `miaochuan-export-${job.id}.json`;
      const m = /filename\*=UTF-8''([^;]+)/i.exec(cd);
      if (m) {
        try {
          filename = decodeURIComponent(m[1]);
        } catch {
          // ignore
        }
      }
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e: any) {
      toast.error(e.message || "下载失败");
    }
  }, []);

  return (
    <Card className="space-y-4 p-6">
      <div className="flex items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2 text-base font-semibold text-slate-900">
          <Zap className="h-5 w-5 text-indigo-500" /> 任务记录
          <span className="rounded-full bg-indigo-100/80 px-2 py-0.5 text-xs font-medium text-indigo-700">
            {jobs.length}
          </span>
          {activeJobId !== null && (
            <span className="rounded-full bg-emerald-100/80 px-2 py-0.5 text-xs font-medium text-emerald-700">运行中</span>
          )}
        </div>
        <Button variant="outline" size="icon" onClick={() => loadJobs()} title="刷新">
          <RefreshCw />
        </Button>
      </div>

      {loading && jobs.length === 0 ? (
        <Loading className="min-h-[24vh]" />
      ) : jobs.length === 0 ? (
        <div className="py-10 text-center">
          <Zap className="mx-auto h-9 w-9 text-slate-300" />
          <div className="mt-3 text-sm font-medium text-slate-600">暂无秒传任务</div>
        </div>
      ) : (
        <div className="space-y-3">
          {jobs.map((job) => (
            <JobRow
              key={job.id}
              job={job}
              expanded={selectedJobId === job.id}
              busy={workingId === job.id}
              onToggle={handleToggle}
              onAction={jobAction}
              onDelete={deleteJob}
              onDownload={downloadExport}
            />
          ))}
        </div>
      )}
    </Card>
  );
});

// ---------- 页面 ----------

export default function Miaochuan() {
  const [tab, setTab] = useState("import");
  const [importDir, setImportDir] = useState<DirRef | null>(null);
  const [exportDir, setExportDir] = useState<DirRef | null>(null);
  const [pickerFor, setPickerFor] = useState<"import" | "export" | null>(null);

  const [importFile, setImportFile] = useState<File | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [sampleCount, setSampleCount] = useState("20");
  const [submitting, setSubmitting] = useState(false);
  const [uploadProgress, setUploadProgress] = useState<number | null>(null);
  const [focusJobId, setFocusJobId] = useState<number | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);
  const uploadAbortRef = useRef<AbortController | null>(null);
  const uploadSeqRef = useRef(0);

  useEffect(() => {
    return () => {
      uploadSeqRef.current += 1;
      uploadAbortRef.current?.abort();
    };
  }, []);

  const beginUpload = () => {
    uploadAbortRef.current?.abort();
    const controller = new AbortController();
    uploadAbortRef.current = controller;
    const seq = ++uploadSeqRef.current;
    setUploadProgress(0);
    return { controller, seq };
  };

  const handleFile = async (file: File) => {
    setImportFile(file);
    setPreview(null);
    setPreviewLoading(true);
    const { controller, seq } = beginUpload();
    try {
      const data = await uploadJsonFile<Preview>("/api/miaochuan/parse", file, {
        signal: controller.signal,
        onProgress: (p) => {
          if (seq === uploadSeqRef.current) setUploadProgress(p);
        },
      });
      if (seq !== uploadSeqRef.current) return;
      setPreview(data);
    } catch (e: any) {
      if (controller.signal.aborted) {
        if (seq === uploadSeqRef.current) toast.message("已取消上传");
      } else {
        toast.error(e.message || "解析 JSON 失败");
      }
      if (seq === uploadSeqRef.current) {
        setImportFile(null);
        if (fileRef.current) fileRef.current.value = "";
      }
    } finally {
      if (seq === uploadSeqRef.current) {
        uploadAbortRef.current = null;
        setUploadProgress(null);
        setPreviewLoading(false);
      }
    }
  };

  const startImport = async (sample: boolean) => {
    if (!importFile) {
      toast.error("请选择秒传 JSON 文件");
      return;
    }
    if (!importDir) {
      toast.error("请选择存放目录");
      return;
    }
    setSubmitting(true);
    const { controller, seq } = beginUpload();
    try {
      const qs = new URLSearchParams({
        targetDirId: importDir.id,
        targetDirName: importDir.name || "",
        targetDirPath: importDir.path || "",
        sample: sample ? "true" : "false",
      });
      if (sample) {
        const n = Math.min(200, Math.max(1, Number(sampleCount) || 20));
        qs.set("sampleCount", String(n));
      }
      let data: { job: Job } | null = null;
      const uploadId = preview?.uploadId;
      if (uploadId) {
        // 复用预览阶段上传的临时文件，避免重复上传整个文件
        qs.set("uploadId", uploadId);
        setUploadProgress(100);
        try {
          data = await api<{ job: Job }>(`/api/miaochuan/import?${qs.toString()}`, {
            method: "POST",
            signal: controller.signal,
            timeoutMs: 300000,
          });
        } catch (err: any) {
          if (controller.signal.aborted) throw err;
          if (!String(err?.message || "").includes("上传缓存")) throw err;
          qs.delete("uploadId");
        }
      }
      if (!data) {
        data = await uploadJsonFile<{ job: Job }>(
          `/api/miaochuan/import?${qs.toString()}`,
          importFile,
          {
            signal: controller.signal,
            onProgress: (p) => {
              if (seq === uploadSeqRef.current) setUploadProgress(p);
            },
          },
        );
      }
      if (seq !== uploadSeqRef.current) return;
      setPreview((prev) => (prev ? { ...prev, uploadId: undefined } : prev));
      toast.success(sample ? "已开始抽样试跑" : "已开始导入");
      if (data?.job?.id) setFocusJobId(data.job.id);
    } catch (e: any) {
      if (controller.signal.aborted) {
        if (seq === uploadSeqRef.current) toast.message("已取消上传");
      } else {
        toast.error(e.message || "启动任务失败");
      }
    } finally {
      if (seq === uploadSeqRef.current) {
        uploadAbortRef.current = null;
        setUploadProgress(null);
        setSubmitting(false);
      }
    }
  };

  const startExport = async () => {
    if (!exportDir) {
      toast.error("请选择要提取的云盘目录");
      return;
    }
    setSubmitting(true);
    try {
      const r = await api<{ job: Job }>("/api/miaochuan/export", {
        method: "POST",
        body: { dirId: exportDir.id, dirName: exportDir.name || "", dirPath: exportDir.path || "" },
      });
      toast.success("已开始提取 JSON");
      if (r?.job?.id) setFocusJobId(r.job.id);
    } catch (e: any) {
      toast.error(e.message || "启动失败");
    } finally {
      setSubmitting(false);
    }
  };

  const canSubmitImport = !!importFile && !!importDir && !previewLoading && !submitting && !!preview && preview.validFiles > 0;

  return (
    <div className="space-y-6">
      <Card className="flex items-center gap-2 p-6 text-base font-semibold text-slate-900">
        <Zap className="h-5 w-5 text-indigo-500" /> 秒传
      </Card>

      <Tabs value={tab} onValueChange={setTab} className="space-y-6">
        <TabsList className="flex w-full max-w-full justify-start overflow-x-auto p-1.5 [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden sm:inline-flex sm:w-auto">
          <TabsTrigger value="import">
            <Upload className="h-4 w-4" /> 导入秒传
          </TabsTrigger>
          <TabsTrigger value="export">
            <FileJson className="h-4 w-4" /> 提取 JSON
          </TabsTrigger>
        </TabsList>

        <TabsContent value="import" forceMount className="space-y-6">
          <Card className="space-y-5 p-6">
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="space-y-2">
                <Label>JSON 文件</Label>
                <input
                  ref={fileRef}
                  type="file"
                  accept=".json,application/json"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (f) handleFile(f);
                  }}
                />
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <Button
                    variant="outline"
                    onClick={() => fileRef.current?.click()}
                    disabled={previewLoading || submitting}
                  >
                    {previewLoading ? <Loader2 className="animate-spin" /> : <FileJson />} 选择 JSON 文件
                  </Button>
                  {importFile && (
                    <span className="min-w-0 max-w-full truncate text-sm text-slate-600" title={importFile.name}>
                      {importFile.name} · {(importFile.size / 1024 / 1024).toFixed(2)} MB
                    </span>
                  )}
                </div>
                {(previewLoading || submitting) && uploadProgress !== null && (
                  <div className="flex flex-wrap items-center gap-2 text-xs text-slate-500">
                    <div className="h-1.5 w-32 overflow-hidden rounded-full bg-white/70">
                      <div
                        className="h-full rounded-full bg-gradient-to-r from-blue-500 to-indigo-500 transition-all"
                        style={{ width: `${uploadProgress}%` }}
                      />
                    </div>
                    <span>
                      {uploadProgress < 100
                        ? `上传中 ${uploadProgress}%`
                        : submitting
                          ? "上传完成，正在启动任务…"
                          : "上传完成，正在解析…"}
                    </span>
                    <button
                      type="button"
                      className="font-medium text-rose-600 hover:underline"
                      onClick={() => uploadAbortRef.current?.abort()}
                    >
                      取消上传
                    </button>
                  </div>
                )}
              </div>
              <div className="space-y-2">
                <Label>存放目录</Label>
                <Button
                  variant="outline"
                  className="w-full justify-start font-normal"
                  onClick={() => setPickerFor("import")}
                  disabled={submitting}
                >
                  <FolderOpen className="shrink-0 text-indigo-500" />
                  <span className={cn("truncate", !importDir && "text-slate-500")}>
                    {importDir ? importDir.path || importDir.name : "选择云盘目录"}
                  </span>
                </Button>
              </div>
            </div>

            {preview && (
              <>
                <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                  <div className="rounded-2xl border border-white/60 bg-white/45 p-3">
                    <div className="text-[11px] text-slate-500">有效文件</div>
                    <div className="mt-0.5 text-base font-semibold text-slate-900">{preview.validFiles}</div>
                  </div>
                  <div className="rounded-2xl border border-white/60 bg-white/45 p-3">
                    <div className="text-[11px] text-slate-500">跳过</div>
                    <div className="mt-0.5 text-base font-semibold text-slate-900">{preview.skippedFiles}</div>
                  </div>
                  <div className="rounded-2xl border border-white/60 bg-white/45 p-3">
                    <div className="text-[11px] text-slate-500">总大小</div>
                    <div className="mt-0.5 text-base font-semibold text-slate-900">{preview.formattedSize}</div>
                  </div>
                  <div className="rounded-2xl border border-white/60 bg-white/45 p-3">
                    <div className="text-[11px] text-slate-500">目录数</div>
                    <div className="mt-0.5 text-base font-semibold text-slate-900">{preview.dirCount}</div>
                  </div>
                </div>
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-slate-500">
                  <span>
                    {(preview.copyEligibleFiles || 0) > 0
                      ? `光鸭原生 JSON · ${preview.copyEligibleFiles} 条可云端直连复制`
                      : (preview.gcidFiles || 0) > 0
                        ? `光鸭原生 JSON（GCID）· ${preview.gcidFiles} 条`
                        : preview.usesBase62Etags
                          ? "Base62 etag"
                          : "HEX MD5 etag"}
                  </span>
                  {preview.commonPath && <span className="min-w-0 max-w-full truncate">commonPath：{preview.commonPath}</span>}
                </div>
                {preview.skippedFiles > 0 && preview.skippedSamples.length > 0 && (
                  <div className="space-y-1 rounded-2xl border border-amber-200/70 bg-amber-50/60 p-3 text-xs text-amber-800">
                    {preview.skippedSamples.map((s, i) => (
                      <div key={i} className="break-all">
                        {s.path}：{s.error}
                      </div>
                    ))}
                  </div>
                )}
              </>
            )}

            <div className="flex flex-col gap-3 border-t border-white/60 pt-4 sm:flex-row sm:items-center sm:justify-between">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs text-slate-500">试跑数量</span>
                <Input
                  value={sampleCount}
                  onChange={(e) => setSampleCount(e.target.value.replace(/[^\d]/g, ""))}
                  inputMode="numeric"
                  className="h-9 w-20"
                  aria-label="试跑数量"
                />
                <Button
                  variant="outline"
                  onClick={() => startImport(true)}
                  disabled={!canSubmitImport}
                  title="均匀抽样少量文件，写入目标目录下的「秒传试跑-任务ID」子目录"
                >
                  {submitting ? <Loader2 className="animate-spin" /> : <FlaskConical />} 抽样试跑
                </Button>
              </div>
              <Button variant="gradient" onClick={() => startImport(false)} disabled={!canSubmitImport}>
                {submitting ? <Loader2 className="animate-spin" /> : <Upload />} 开始导入
              </Button>
            </div>
          </Card>
        </TabsContent>

        <TabsContent value="export" forceMount className="space-y-6">
          <Card className="space-y-5 p-6">
            <div className="max-w-xl space-y-2">
              <Label>云盘目录</Label>
              <Button
                variant="outline"
                className="w-full justify-start font-normal"
                onClick={() => setPickerFor("export")}
                disabled={submitting}
              >
                <FolderOpen className="shrink-0 text-indigo-500" />
                <span className={cn("truncate", !exportDir && "text-slate-500")}>
                  {exportDir ? exportDir.path || exportDir.name : "选择要提取 JSON 的云盘目录"}
                </span>
              </Button>
            </div>
            <div className="flex justify-end border-t border-white/60 pt-4">
              <Button variant="gradient" onClick={startExport} disabled={!exportDir || submitting}>
                {submitting ? <Loader2 className="animate-spin" /> : <FileJson />} 提取 JSON
              </Button>
            </div>
          </Card>
        </TabsContent>
      </Tabs>

      <JobsPanel focusJobId={focusJobId} />

      <DirectoryPicker
        open={pickerFor !== null}
        onOpenChange={(o) => {
          if (!o) setPickerFor(null);
        }}
        title={pickerFor === "export" ? "选择要提取的云盘目录" : "选择存放目录"}
        initialDir={pickerFor === "export" ? exportDir : importDir}
        onSelect={(dir) => {
          if (pickerFor === "export") setExportDir(dir);
          else setImportDir(dir);
          setPickerFor(null);
        }}
      />
    </div>
  );
}
