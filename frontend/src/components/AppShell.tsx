import { useCallback, useEffect, useRef, useState } from "react";
import { NavLink, Outlet, useLocation, useNavigate } from "react-router-dom";
import {
  LayoutDashboard,
  ScanLine,
  PackageCheck,
  ListChecks,
  TriangleAlert,
  LibraryBig,
  Settings,
  LogOut,
  Clapperboard,
  RefreshCw,
  Menu,
  X,
  Zap,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAppEvents } from "@/lib/sse";
import { useAuth } from "@/lib/auth";
import { JobsProvider } from "@/lib/jobs";
import { JobsDock } from "@/components/JobsDock";
import { VersionBadge } from "@/components/VersionBadge";
import { cn } from "@/lib/utils";

const NAV = [
  { to: "/", label: "仪表盘", icon: LayoutDashboard, end: true },
  { to: "/scan", label: "收件箱", icon: ScanLine },
  { to: "/staging", label: "中转站", icon: PackageCheck },
  { to: "/incomplete", label: "不完整", icon: ListChecks },
  { to: "/failed", label: "失败项", icon: TriangleAlert },
  { to: "/library", label: "媒体库", icon: LibraryBig },
  { to: "/miaochuan", label: "秒传", icon: Zap },
  { to: "/settings", label: "设置", icon: Settings },
];

const TITLES: Record<string, string> = {
  "/": "仪表盘",
  "/scan": "收件箱",
  "/staging": "中转站",
  "/incomplete": "不完整",
  "/failed": "失败项",
  "/library": "媒体库",
  "/miaochuan": "秒传",
  "/settings": "设置",
};

interface DashCounts {
  staged: number;
  incomplete: number;
  failed: number;
}

export function AppShell() {
  const { user, logout } = useAuth();
  const navigate = useNavigate();
  const location = useLocation();
  const [counts, setCounts] = useState<DashCounts>({ staged: 0, incomplete: 0, failed: 0 });
  const [mobileOpen, setMobileOpen] = useState(false);
  const countsTimer = useRef<number | undefined>(undefined);

  const refreshCounts = useCallback(() => {
    api<{ stats: DashCounts }>("/api/counts")
      .then((r) => setCounts(r.stats))
      .catch(() => {});
  }, []);

  const scheduleCountsRefresh = useCallback(() => {
    if (countsTimer.current) window.clearTimeout(countsTimer.current);
    countsTimer.current = window.setTimeout(refreshCounts, 500);
  }, [refreshCounts]);

  useEffect(() => {
    return () => {
      if (countsTimer.current) window.clearTimeout(countsTimer.current);
    };
  }, []);

  useEffect(() => {
    refreshCounts();
  }, [location.pathname, refreshCounts]);

  // 路由变化时自动收起移动端抽屉
  useEffect(() => {
    setMobileOpen(false);
  }, [location.pathname]);

  useEffect(() => {
    if (!mobileOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMobileOpen(false);
    };
    document.addEventListener("keydown", onKey);
    const prev = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.removeEventListener("keydown", onKey);
      document.body.style.overflow = prev;
    };
  }, [mobileOpen]);

  useAppEvents((ev) => {
    if (ev.type === "work" || ev.type === "task" || ev.type === "resync") {
      scheduleCountsRefresh();
    } else if (ev.type === "job" && ev.payload?.status && ev.payload.status !== "running") {
      scheduleCountsRefresh();
    } else if (ev.type === "alert") {
      toast.warning(ev.payload?.title || "新提醒", { description: ev.payload?.message });
    } else if (ev.type === "notify") {
      toast.message(ev.payload?.message || "");
    }
  });

  useEffect(() => {
    const t = window.setInterval(refreshCounts, 60000);
    return () => window.clearInterval(t);
  }, [refreshCounts]);

  const badgeFor = (to: string) => {
    if (to === "/staging") return counts.staged;
    if (to === "/incomplete") return counts.incomplete;
    if (to === "/failed") return counts.failed;
    return 0;
  };

  const doLogout = async () => {
    try {
      await api("/api/auth/logout", { method: "POST" });
    } catch {
      // 即使网络失败也在本地清除登录态
    }
    logout();
    navigate("/login");
  };

  const sidebarContent = (onNavigate?: () => void) => (
    <>
      <div className="flex items-center gap-3 px-2 py-2 pr-10">
        <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-2xl bg-gradient-to-br from-blue-500 via-indigo-500 to-violet-500 text-white shadow-lg shadow-indigo-500/30">
          <Clapperboard className="h-5 w-5" />
        </div>
        <div className="min-w-0">
          <span className="text-gradient text-2xl font-semibold tracking-tight">Gymedia</span>
        </div>
      </div>

      <nav className="mt-4 flex flex-1 flex-col gap-1.5 overflow-y-auto">
        {NAV.map((item) => {
          const Icon = item.icon;
          const badge = badgeFor(item.to);
          return (
            <NavLink
              key={item.to}
              to={item.to}
              end={item.end}
              onClick={onNavigate}
              className={({ isActive }) =>
                cn(
                  "group flex items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-medium transition-all",
                  isActive
                    ? "border border-white/80 bg-white/85 text-slate-900 shadow-sm"
                    : "border border-transparent text-slate-600 hover:bg-white/50 hover:text-slate-900",
                )
              }
            >
              <Icon className="h-[18px] w-[18px]" />
              <span className="flex-1">{item.label}</span>
              {badge > 0 && (
                <span className="rounded-full bg-indigo-500/90 px-2 py-0.5 text-[11px] font-semibold text-white">
                  {badge > 99 ? "99+" : badge}
                </span>
              )}
            </NavLink>
          );
        })}
      </nav>

      <VersionBadge />

      <div className="glass-soft flex items-center gap-3 p-3">
        <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-gradient-to-br from-sky-400 to-indigo-500 text-sm font-semibold text-white">
          {(user?.username || "A").slice(0, 1).toUpperCase()}
        </div>
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium text-slate-800">{user?.username || "admin"}</div>
          <div className="text-[11px] text-slate-500">管理员</div>
        </div>
        <button
          type="button"
          onClick={doLogout}
          title="退出登录"
          aria-label="退出登录"
          className="rounded-xl p-2 text-slate-500 transition hover:bg-white hover:text-rose-600"
        >
          <LogOut className="h-4 w-4" />
        </button>
      </div>
    </>
  );

  return (
    <JobsProvider>
    <div className="relative min-h-screen w-full overflow-x-hidden">
      {/* 桌面端固定侧边栏 */}
      <aside className="fixed inset-y-0 left-0 z-40 hidden w-[264px] p-4 lg:block">
        <div className="glass-strong flex h-[calc(100vh-2rem)] flex-col rounded-[28px] p-4">
          {sidebarContent()}
        </div>
      </aside>

      {/* 移动端抽屉 */}
      {mobileOpen && (
        <div className="fixed inset-0 z-50 lg:hidden" role="dialog" aria-modal="true">
          <div
            className="absolute inset-0 bg-slate-900/30 backdrop-blur-sm animate-in fade-in-0"
            onClick={() => setMobileOpen(false)}
          />
          <div className="glass-strong absolute inset-y-0 left-0 flex w-[280px] max-w-[85vw] flex-col rounded-r-[28px] p-4 shadow-2xl animate-in fade-in-0 slide-in-from-left-4 duration-200">
            <button
              type="button"
              onClick={() => setMobileOpen(false)}
              aria-label="关闭导航"
              className="absolute right-3 top-4 rounded-full bg-white/70 p-1.5 text-slate-500 transition hover:bg-white hover:text-slate-900"
            >
              <X className="h-4 w-4" />
            </button>
            {sidebarContent(() => setMobileOpen(false))}
          </div>
        </div>
      )}

      <div className="flex min-h-screen min-w-0 flex-col lg:pl-[264px]">
        <header className="sticky top-0 z-30 px-4 pb-2 pt-4 backdrop-blur-xl sm:px-6 lg:px-8 lg:pt-6">
          <div className="glass flex items-center gap-2 rounded-2xl px-3 py-2 sm:gap-3 sm:rounded-full sm:px-5 sm:py-2.5">
            <button
              type="button"
              onClick={() => setMobileOpen(true)}
              aria-label="打开导航"
              className="glass-pill flex h-9 w-9 shrink-0 items-center justify-center text-slate-700 transition hover:bg-white lg:hidden"
            >
              <Menu className="h-4 w-4" />
            </button>
            <span className="min-w-0 flex-1 truncate text-base font-semibold text-slate-900 md:text-lg">
              {TITLES[location.pathname] || "Gymedia"}
            </span>
            <button
              type="button"
              onClick={refreshCounts}
              aria-label="刷新状态"
              className="glass-pill flex shrink-0 items-center gap-1.5 px-3 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-white"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">刷新状态</span>
            </button>
          </div>
        </header>

        <main className="min-w-0 flex-1 px-4 pb-10 pt-4 sm:px-6 lg:px-8 lg:pt-6">
          <div className="mx-auto w-full max-w-6xl animate-fade-up">
            <Outlet />
          </div>
        </main>
      </div>
      <JobsDock />
    </div>
    </JobsProvider>
  );
}
