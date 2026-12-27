import { useCallback, useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, Check, ChevronRight, Copy, Info, RefreshCw } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

interface VersionInfo {
  name: string;
  version: string;
  gitSha: string;
  gitShaShort: string;
  buildTime: string;
  startedAt: string;
  uptimeSeconds: number;
  arch: string;
  os: string;
}

const FRONTEND_BUILD_TIME =
  typeof __FRONTEND_BUILD_TIME__ !== "undefined" ? __FRONTEND_BUILD_TIME__ : "unknown";

function isUnknown(v: string | null | undefined): boolean {
  return !v || v === "unknown" || v === "null";
}

function formatTime(v: string | null | undefined): string {
  if (isUnknown(v)) return "未知";
  const d = new Date(v as string);
  if (Number.isNaN(d.getTime())) return v as string;
  return d.toLocaleString("zh-CN", { hour12: false });
}

function formatUptime(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds || 0));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  const parts: string[] = [];
  if (d) parts.push(`${d}天`);
  if (h || d) parts.push(`${h}小时`);
  if (m || h || d) parts.push(`${m}分钟`);
  parts.push(`${sec}秒`);
  return parts.join(" ");
}

function Row({
  label,
  children,
  mono,
}: {
  label: string;
  children: ReactNode;
  mono?: boolean;
}) {
  return (
    <div className="flex items-start justify-between gap-4 rounded-xl bg-white/55 px-3 py-2">
      <span className="shrink-0 text-xs text-slate-500">{label}</span>
      <span
        className={cn(
          "min-w-0 break-all text-right text-xs font-medium text-slate-800",
          mono && "font-mono",
        )}
      >
        {children}
      </span>
    </div>
  );
}

/** 侧边栏版本信息：显示当前后端提交缩写，点击查看完整构建/运行信息，用于确认镜像是否已更新。 */
export function VersionBadge() {
  const [open, setOpen] = useState(false);
  const [info, setInfo] = useState<VersionInfo | null>(null);
  const [error, setError] = useState<{ status?: number; message: string } | null>(null);
  const [loading, setLoading] = useState(false);
  const [copied, setCopied] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const data = await api<VersionInfo>("/api/version");
      setInfo(data);
      setError(null);
    } catch (e: any) {
      setInfo(null);
      setError({ status: e?.status, message: e?.message || "读取版本信息失败" });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const openDialog = () => {
    setOpen(true);
    load();
  };

  const copySha = async () => {
    if (!info || isUnknown(info.gitSha)) return;
    try {
      await navigator.clipboard.writeText(info.gitSha);
      setCopied(true);
      toast.success("已复制完整提交 SHA");
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      toast.error("复制失败，请手动选择复制");
    }
  };

  const shaLabel = info && !isUnknown(info.gitShaShort) ? info.gitShaShort : "未知";
  const isOld = !!error && error.status === 404;

  return (
    <>
      <button
        type="button"
        onClick={openDialog}
        title="查看当前运行版本"
        className={cn(
          "glass-soft group mb-2 flex w-full items-center gap-2.5 rounded-2xl px-3 py-2 text-left transition hover:bg-white/80",
          error && "border-amber-200/80",
        )}
      >
        <span
          className={cn(
            "flex h-7 w-7 shrink-0 items-center justify-center rounded-xl",
            error ? "bg-amber-100 text-amber-700" : "bg-indigo-100 text-indigo-600",
          )}
        >
          {error ? <AlertTriangle className="h-3.5 w-3.5" /> : <Info className="h-3.5 w-3.5" />}
        </span>
        <span className="min-w-0 flex-1">
          <span className="block truncate text-xs font-medium text-slate-700">
            版本 {info?.version || "—"} · {loading && !info ? "读取中…" : shaLabel}
          </span>
          <span className="block truncate text-[10px] text-slate-400">
            {isOld ? "旧镜像（无版本接口）" : "点击查看构建信息"}
          </span>
        </span>
        <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-400 transition group-hover:translate-x-0.5 group-hover:text-slate-600" />
      </button>

      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <Info className="h-5 w-5 text-indigo-500" /> 版本信息
            </DialogTitle>
            <DialogDescription>
              NAS 正在运行的服务端与前端构建信息，用于确认是否已导入最新镜像。
            </DialogDescription>
          </DialogHeader>

          {isOld && (
            <div className="flex items-start gap-2 rounded-2xl border border-amber-200 bg-amber-50/80 px-3 py-2.5 text-xs text-amber-800">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
              <div>
                当前后端没有 <code className="font-mono">/api/version</code> 接口（404），
                说明容器还在运行<strong>旧镜像</strong>，导入新镜像并重建容器后再查看即可。
              </div>
            </div>
          )}
          {error && !isOld && (
            <div className="flex items-start gap-2 rounded-2xl border border-rose-200 bg-rose-50/80 px-3 py-2.5 text-xs text-rose-700">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
              <div>读取版本信息失败：{error.message}</div>
            </div>
          )}

          {info && (
            <div className="space-y-1.5">
              <Row label="版本">v{info.version}</Row>
              <Row label="Git 提交" mono>
                <span className="inline-flex flex-wrap items-center justify-end gap-1.5">
                  <span>{info.gitShaShort}</span>
                  {!isUnknown(info.gitSha) && (
                    <button
                      type="button"
                      onClick={copySha}
                      title="复制完整 SHA"
                      className="rounded-md p-1 text-slate-400 transition hover:bg-white hover:text-slate-700"
                    >
                      {copied ? <Check className="h-3 w-3 text-emerald-600" /> : <Copy className="h-3 w-3" />}
                    </button>
                  )}
                </span>
              </Row>
              {!isUnknown(info.gitSha) && (
                <Row label="完整 SHA" mono>
                  <span className="text-[11px] text-slate-500">{info.gitSha}</span>
                </Row>
              )}
              <Row label="镜像构建时间">
                {isUnknown(info.buildTime) ? (
                  <span className="text-amber-700">未知（未注入构建时间）</span>
                ) : (
                  formatTime(info.buildTime)
                )}
              </Row>
              <Row label="后端启动时间">{formatTime(info.startedAt)}</Row>
              <Row label="已运行">{formatUptime(info.uptimeSeconds)}</Row>
              <Row label="运行平台" mono>
                {info.os}/{info.arch}
              </Row>
              <Row label="前端构建时间">{formatTime(FRONTEND_BUILD_TIME)}</Row>
            </div>
          )}

          <div className="flex items-center justify-between gap-2 pt-1">
            <span className="text-[11px] text-slate-400">
              {info && !isUnknown(info.gitSha)
                ? "提交 SHA 与 GitHub/Actions 对应提交一致即为最新构建"
                : "本地开发构建不会注入提交 SHA"}
            </span>
            <button
              type="button"
              onClick={load}
              disabled={loading}
              className="glass-pill flex shrink-0 items-center gap-1.5 px-3 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-white disabled:opacity-60"
            >
              <RefreshCw className={cn("h-3.5 w-3.5", loading && "animate-spin")} />
              刷新
            </button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
