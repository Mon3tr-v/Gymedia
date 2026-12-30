import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { FolderInput, Loader2, Play, ScanLine } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { cn, formatTime } from "@/lib/utils";
import type { SettingsData, TaskRow } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { Progress } from "@/components/ui/progress";

function statusBadge(status: string) {
  if (status === "running") return <Badge variant="info">进行中</Badge>;
  if (status === "success") return <Badge variant="success">已完成</Badge>;
  return <Badge variant="danger">失败</Badge>;
}

export default function Scan() {
  const [tasks, setTasks] = useState<TaskRow[]>([]);
  const [settings, setSettings] = useState<SettingsData | null>(null);
  const [starting, setStarting] = useState(false);
  const [loading, setLoading] = useState(true);
  const prevStatus = useRef<Record<number, string>>({});

  const load = useCallback(async () => {
    try {
      const [t, s] = await Promise.all([
        api<{ tasks: TaskRow[] }>("/api/tasks?limit=12"),
        api<SettingsData>("/api/settings"),
      ]);
      setTasks(t.tasks || []);
      setSettings(s);
      for (const task of t.tasks || []) prevStatus.current[task.id] = task.status;
    } catch (e: any) {
      toast.error(e.message || "读取任务失败");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useAppEvents((ev) => {
    if (ev.type === "resync") {
      load();
      return;
    }
    if (ev.type !== "task") return;
    const t = ev.payload as TaskRow;
    if (!t || !t.id) return;
    const prev = prevStatus.current[t.id];
    prevStatus.current[t.id] = t.status;
    if (prev !== t.status) {
      if (t.status === "success") toast.success(t.message || "扫描完成");
      if (t.status === "failed") toast.error(t.message || "扫描失败");
    }
    setTasks((list) => {
      const others = list.filter((x) => x.id !== t.id);
      return [t, ...others].sort((a, b) => b.id - a.id).slice(0, 12);
    });
  });

  const startScan = async () => {
    setStarting(true);
    try {
      const r = await api<{ task: TaskRow }>("/api/scan/start", { method: "POST" });
      setTasks((list) => [r.task, ...list.filter((x) => x.id !== r.task.id)]);
      toast.success("扫描任务已启动");
    } catch (e: any) {
      toast.error(e.message || "启动扫描失败");
    } finally {
      setStarting(false);
    }
  };

  const active = tasks.find((t) => t.status === "running");
  const latest = active || tasks[0];
  const pct = latest
    ? latest.total > 0
      ? Math.round((latest.processed / latest.total) * 100)
      : latest.status === "success"
        ? 100
        : 0
    : 0;
  const dirs = settings?.directories;

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <CardTitle className="flex items-center gap-2">
            <FolderInput className="h-5 w-5 text-indigo-500" /> 收件箱
          </CardTitle>
          <Button variant="gradient" size="lg" className="w-full sm:w-auto" onClick={startScan} disabled={starting || !!active}>
            {starting || active ? <Loader2 className="animate-spin" /> : <Play />}
            {active ? "扫描中…" : "开始扫描"}
          </Button>
        </CardHeader>
        <CardContent className="space-y-3">
          <div className="flex flex-wrap items-center gap-2 rounded-2xl border border-white/60 bg-white/50 px-4 py-3 text-sm">
            <span className="text-slate-500">路径</span>
            {dirs?.inbox ? (
              <span className="min-w-0 break-all font-mono text-slate-800">{dirs.inbox.path}</span>
            ) : (
              <span className="text-rose-600">未配置</span>
            )}
          </div>
          {(!dirs?.inbox || !dirs?.staging || !dirs?.incomplete || !dirs?.failed || !dirs?.library) && (
            <div className="rounded-2xl border border-amber-200/80 bg-amber-50/80 px-4 py-3 text-sm text-amber-800">
              目录未配置完整，前往{" "}
              <Link to="/settings" className="font-medium underline underline-offset-2">
                设置
              </Link>
            </div>
          )}
        </CardContent>
      </Card>

      {latest && (
        <Card>
          <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
            <div className="min-w-0">
              <CardTitle className="flex flex-wrap items-center gap-2">
                <ScanLine className="h-5 w-5 text-indigo-500" /> 任务 #{latest.id}
                {statusBadge(latest.status)}
              </CardTitle>
              <CardDescription className="mt-1 break-words">{latest.message || "—"}</CardDescription>
            </div>
            <div className="shrink-0 text-xs text-slate-400 sm:text-right">
              <div>开始：{formatTime(latest.startedAt)}</div>
              {latest.finishedAt && <div>结束：{formatTime(latest.finishedAt)}</div>}
            </div>
          </CardHeader>
          <CardContent className="space-y-4">
            <Progress value={pct} />
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              {[
                { label: "视频总数", value: latest.total, cls: "text-slate-900" },
                { label: "已处理", value: latest.processed, cls: "text-indigo-600" },
                { label: "成功", value: latest.succeeded, cls: "text-emerald-600" },
                { label: "失败", value: latest.failed, cls: "text-rose-600" },
              ].map((s) => (
                <div key={s.label} className="rounded-2xl border border-white/60 bg-white/45 px-4 py-3">
                  <div className="text-xs text-slate-500">{s.label}</div>
                  <div className={cn("mt-1 text-2xl font-semibold", s.cls)}>{s.value}</div>
                </div>
              ))}
            </div>
          </CardContent>
        </Card>
      )}

      <Card>
        <CardHeader>
          <CardTitle>历史任务</CardTitle>
        </CardHeader>
        <CardContent>
          {loading ? (
            <Loading className="py-6" />
          ) : tasks.length === 0 ? (
            <div className="py-8 text-center text-sm text-slate-400">还没有扫描记录</div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full min-w-[640px] text-sm">
                <thead>
                  <tr className="text-left text-xs text-slate-400">
                    <th className="pb-2 font-medium">#</th>
                    <th className="pb-2 font-medium">状态</th>
                    <th className="pb-2 font-medium">进度</th>
                    <th className="pb-2 font-medium">结果</th>
                    <th className="pb-2 font-medium">说明</th>
                    <th className="pb-2 text-right font-medium">开始时间</th>
                  </tr>
                </thead>
                <tbody>
                  {tasks.map((t) => (
                    <tr key={t.id} className="border-t border-white/50">
                      <td className="py-2.5 font-mono text-xs text-slate-500">{t.id}</td>
                      <td className="py-2.5">{statusBadge(t.status)}</td>
                      <td className="py-2.5 text-slate-600">
                        {t.processed}/{t.total}
                      </td>
                      <td className="py-2.5 text-xs">
                        <span className="text-emerald-600">成功 {t.succeeded}</span>
                        <span className="mx-1.5 text-slate-300">/</span>
                        <span className="text-rose-600">失败 {t.failed}</span>
                      </td>
                      <td className="max-w-[260px] truncate py-2.5 text-xs text-slate-500" title={t.message || ""}>
                        {t.message || "—"}
                      </td>
                      <td className="py-2.5 text-right text-xs text-slate-400">{formatTime(t.startedAt)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
