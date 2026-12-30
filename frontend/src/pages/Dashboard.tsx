import { useCallback, useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import {
  Activity,
  AlertTriangle,
  BellRing,
  CheckCheck,
  Cloud,
  HardDrive,
  LibraryBig,
  ListChecks,
  Loader2,
  PackageCheck,
  Play,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { isJobFinal, useJobs } from "@/lib/jobs";
import { cn, formatBytes, formatRelative } from "@/lib/utils";
import type { ActivityLog, AlertRow, Job, TaskRow } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Loading } from "@/components/Loading";
import { Progress } from "@/components/ui/progress";

interface DashData {
  stats: { staged: number; incomplete: number; library: number; failed: number; needsAttention: number };
  alertsUnread: number;
  alerts: AlertRow[];
  logs: ActivityLog[];
  activeTask: TaskRow | null;
  lastTask: TaskRow | null;
  storage: { total: number; used: number } | null;
  guangya: { loggedIn: boolean; user: any; expiresAt: number | null };
}

export default function Dashboard() {
  const navigate = useNavigate();
  const [dash, setDash] = useState<DashData | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const { jobs, trackJob } = useJobs();
  const refreshRunning = jobs.some((j) => j.status === "running" && j.kind === "refresh_works");

  const load = useCallback(async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      setDash(await api<DashData>("/api/dashboard"));
    } catch (e: any) {
      if (!silent) toast.error(e.message || "读取仪表盘失败");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    return () => {
      if (timer.current) window.clearTimeout(timer.current);
    };
  }, []);

  useAppEvents((ev) => {
    const jobFinished = ev.type === "job" && isJobFinal(ev.payload);
    if (!["task", "work", "alert", "guangya", "resync"].includes(ev.type) && !jobFinished) return;
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => load(true), 600);
  });

  const startScan = async () => {
    setBusy("scan");
    try {
      await api("/api/scan/start", { method: "POST" });
      toast.success("扫描任务已启动");
      navigate("/scan");
    } catch (e: any) {
      toast.error(e.message || "启动扫描失败");
    } finally {
      setBusy(null);
    }
  };

  const refreshWorks = async () => {
    if (refreshRunning) return;
    try {
      const r = await api<{ job: Job }>("/api/works/refresh", { method: "POST" });
      trackJob(r.job);
    } catch (e: any) {
      toast.error(e.message || "启动检查更新失败");
    }
  };

  const readAlert = async (id: number) => {
    try {
      await api(`/api/alerts/${id}/read`, { method: "POST" });
      load(true);
    } catch (e: any) {
      toast.error(e.message);
    }
  };

  const readAll = async () => {
    try {
      await api("/api/alerts/read-all", { method: "POST" });
      load(true);
    } catch (e: any) {
      toast.error(e.message);
    }
  };

  if (loading && !dash) {
    return <Loading className="min-h-[55vh]" />;
  }
  if (!dash) return null;

  const statCards = [
    { label: "中转站待确认", value: dash.stats.staged, icon: PackageCheck, to: "/staging", tone: "from-indigo-500 to-blue-500" },
    { label: "不完整作品", value: dash.stats.incomplete, icon: ListChecks, to: "/incomplete", tone: "from-amber-500 to-orange-500" },
    { label: "失败项", value: dash.stats.failed, icon: TriangleAlert, to: "/failed", tone: "from-rose-500 to-pink-500" },
    { label: "媒体库作品", value: dash.stats.library, icon: LibraryBig, to: "/library", tone: "from-emerald-500 to-teal-500" },
  ];
  const task = dash.activeTask || dash.lastTask;
  const pct = task && task.total > 0 ? Math.round((task.processed / task.total) * 100) : task?.status === "success" ? 100 : 0;

  return (
    <div className="space-y-6">
      {/* Hero */}
      <Card className="relative overflow-hidden p-6">
        <div className="pointer-events-none absolute -right-16 -top-24 h-64 w-64 rounded-full bg-gradient-to-br from-indigo-300/40 to-sky-300/30 blur-3xl" />
        <div className="relative flex flex-col gap-4 md:flex-row md:items-center">
          <div className="flex flex-1 items-center gap-2 text-sm font-medium text-indigo-600">
            <span className={cn("h-2 w-2 rounded-full", dash.guangya.loggedIn ? "bg-emerald-500" : "bg-rose-500")} />
            {dash.guangya.loggedIn ? "光鸭云盘已连接" : "光鸭云盘未登录"}
          </div>
          <div className="flex flex-wrap gap-2">
            <Button variant="gradient" onClick={startScan} disabled={busy !== null || !!dash.activeTask}>
              {busy === "scan" || dash.activeTask ? <Loader2 className="animate-spin" /> : <Play />}
              {dash.activeTask ? "扫描中…" : "开始扫描"}
            </Button>
            <Button variant="outline" onClick={refreshWorks} disabled={refreshRunning}>
              {refreshRunning ? <Loader2 className="animate-spin" /> : <RefreshCw />}
              {refreshRunning ? "检查中…" : "检查更新"}
            </Button>
          </div>
        </div>
      </Card>

      {/* Stats */}
      <div className="grid grid-cols-1 gap-6 sm:grid-cols-2 xl:grid-cols-4">
        {statCards.map((s) => {
          const Icon = s.icon;
          return (
            <Link key={s.label} to={s.to} className="group min-w-0">
              <Card className="p-5 transition-all group-hover:-translate-y-0.5 group-hover:bg-white/70">
                <div className="flex items-center justify-between">
                  <div>
                    <div className="text-sm text-slate-500">{s.label}</div>
                    <div className="mt-2 text-3xl font-semibold tracking-tight text-slate-900">{s.value}</div>
                  </div>
                  <div className={cn("flex h-12 w-12 items-center justify-center rounded-2xl bg-gradient-to-br text-white shadow-lg", s.tone)}>
                    <Icon className="h-5 w-5" />
                  </div>
                </div>
              </Card>
            </Link>
          );
        })}
      </div>

      <div className="grid grid-cols-1 gap-6 lg:grid-cols-3">
        <div className="min-w-0 space-y-6 lg:col-span-2">
          {/* Alerts */}
          <Card>
            <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
              <div className="min-w-0">
                <CardTitle className="flex items-center gap-2">
                  <BellRing className="h-4 w-4 text-amber-500" /> 内容更新提醒
                  {dash.alertsUnread > 0 && <Badge variant="warning">{dash.alertsUnread} 条未读</Badge>}
                </CardTitle>
              </div>
              {dash.alertsUnread > 0 && (
                <Button size="sm" variant="ghost" onClick={readAll}>
                  <CheckCheck /> 全部已读
                </Button>
              )}
            </CardHeader>
            <CardContent className="space-y-2">
              {dash.alerts.length === 0 ? (
                <div className="rounded-2xl border border-dashed border-white/70 bg-white/30 px-4 py-8 text-center text-sm text-slate-400">
                  暂无提醒
                </div>
              ) : (
                dash.alerts.map((a) => (
                  <div
                    key={a.id}
                    className={cn(
                      "flex items-start gap-3 rounded-2xl border border-white/60 px-4 py-3 text-sm",
                      a.read ? "bg-white/35" : "bg-amber-50/70",
                    )}
                  >
                    <AlertTriangle className={cn("mt-0.5 h-4 w-4 shrink-0", a.read ? "text-slate-400" : "text-amber-500")} />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="min-w-0 break-words font-medium text-slate-800">{a.title}</span>
                        {!a.read && <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-amber-500" />}
                        <span className="ml-auto shrink-0 text-[11px] text-slate-400">{formatRelative(a.createdAt)}</span>
                      </div>
                      <div className="mt-0.5 break-words text-xs leading-relaxed text-slate-500">{a.message}</div>
                    </div>
                    {!a.read && (
                      <Button size="sm" variant="ghost" onClick={() => readAlert(a.id)}>
                        已读
                      </Button>
                    )}
                  </div>
                ))
              )}
            </CardContent>
          </Card>

          {/* Activity */}
          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2">
                <Activity className="h-4 w-4 text-indigo-500" /> 最近活动
              </CardTitle>
            </CardHeader>
            <CardContent>
              {dash.logs.length === 0 ? (
                <div className="py-6 text-center text-sm text-slate-400">暂无活动记录</div>
              ) : (
                <div className="space-y-3">
                  {dash.logs.map((l) => (
                    <div key={l.id} className="flex items-start gap-3 text-sm">
                      <span
                        className={cn(
                          "mt-1.5 h-2 w-2 shrink-0 rounded-full",
                          l.level === "error" ? "bg-rose-500" : l.level === "warn" ? "bg-amber-500" : "bg-emerald-500",
                        )}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="break-words text-slate-700">{l.message}</div>
                        <div className="text-[11px] text-slate-400">
                          {formatRelative(l.createdAt)} · {l.category}
                        </div>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </CardContent>
          </Card>
        </div>

        <div className="min-w-0 space-y-6">
          {/* Storage */}
          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2">
                <HardDrive className="h-4 w-4 text-sky-500" /> 云盘存储
              </CardTitle>
            </CardHeader>
            <CardContent>
              {dash.storage ? (
                <>
                  <div className="flex items-baseline justify-between">
                    <span className="text-2xl font-semibold text-slate-900">{formatBytes(dash.storage.used)}</span>
                    <span className="text-xs text-slate-500">共 {formatBytes(dash.storage.total)}</span>
                  </div>
                  <Progress
                    className="mt-3"
                    value={dash.storage.total > 0 ? (dash.storage.used / dash.storage.total) * 100 : 0}
                  />
                  <div className="mt-2 text-xs text-slate-500">
                    已使用 {dash.storage.total > 0 ? ((dash.storage.used / dash.storage.total) * 100).toFixed(1) : "0"}%
                  </div>
                </>
              ) : (
                <div className="space-y-3 text-sm text-slate-500">
                  <div className="flex items-center gap-2">
                    <Cloud className="h-4 w-4 text-slate-400" /> 未登录
                  </div>
                  <Button asChild size="sm" variant="outline">
                    <Link to="/settings">前往设置登录</Link>
                  </Button>
                </div>
              )}
            </CardContent>
          </Card>

          {/* Scan task */}
          <Card>
            <CardHeader>
              <CardTitle>最近扫描任务</CardTitle>
            </CardHeader>
            <CardContent>
              {!task ? (
                <div className="text-sm text-slate-400">还没有执行过扫描</div>
              ) : (
                <div className="space-y-3">
                  <div className="flex items-center gap-2 text-sm">
                    <Badge
                      variant={
                        task.status === "running" ? "info" : task.status === "success" ? "success" : "danger"
                      }
                    >
                      {task.status === "running" ? "进行中" : task.status === "success" ? "已完成" : "失败"}
                    </Badge>
                    <span className="text-xs text-slate-500">#{task.id}</span>
                  </div>
                  <Progress value={pct} />
                  <div className="text-xs text-slate-500">{task.message || "—"}</div>
                  <div className="grid grid-cols-3 gap-2 text-center text-xs">
                    <div className="rounded-xl bg-white/50 py-2">
                      <div className="text-slate-400">总数</div>
                      <div className="font-semibold text-slate-800">{task.total}</div>
                    </div>
                    <div className="rounded-xl bg-white/50 py-2">
                      <div className="text-slate-400">成功</div>
                      <div className="font-semibold text-emerald-600">{task.succeeded}</div>
                    </div>
                    <div className="rounded-xl bg-white/50 py-2">
                      <div className="text-slate-400">失败</div>
                      <div className="font-semibold text-rose-600">{task.failed}</div>
                    </div>
                  </div>
                  <Button asChild variant="outline" size="sm" className="w-full">
                    <Link to="/scan">查看扫描详情</Link>
                  </Button>
                </div>
              )}
            </CardContent>
          </Card>
        </div>
      </div>
    </div>
  );
}
