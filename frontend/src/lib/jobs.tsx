import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { toast } from "sonner";
import { api, ApiError } from "./api";
import { useAppEvents } from "./sse";
import type { Job } from "./types";

const FINAL_STATUSES = new Set(["success", "failed", "partial"]);

export function isJobFinal(job: Job | null | undefined): boolean {
  return !!job && FINAL_STATUSES.has(job.status);
}

interface JobsContextValue {
  jobs: Job[];
  /** 立即把接口返回的后台任务加入悬浮进度（避免等待 SSE 首包）。 */
  trackJob: (job: Job | null | undefined) => void;
  dismissJob: (id: string) => void;
}

const JobsContext = createContext<JobsContextValue>({
  jobs: [],
  trackJob: () => {},
  dismissJob: () => {},
});

export function useJobs() {
  return useContext(JobsContext);
}

/** 全局后台任务状态：合并接口返回、SSE `job` 事件与页面加载时的活动任务；结束时统一 toast。 */
export function JobsProvider({ children }: { children: ReactNode }) {
  const [jobs, setJobs] = useState<Job[]>([]);
  const notified = useRef<Set<string>>(new Set());
  const jobsRef = useRef<Job[]>([]);
  const pollFailures = useRef<Map<string, number>>(new Map());
  jobsRef.current = jobs;

  const upsert = useCallback((job: Job) => {
    if (!job || !job.id) return;
    if (FINAL_STATUSES.has(job.status)) pollFailures.current.delete(job.id);
    setJobs((prev) => {
      const idx = prev.findIndex((x) => x.id === job.id);
      if (idx >= 0) {
        const old = prev[idx];
        // 接口立即返回的「running 初始快照」可能晚于 SSE 的完成事件到达，禁止回退
        if (old.status !== "running" && job.status === "running") return prev;
        if (old.status === "running" && job.status === "running" && job.processed < old.processed) {
          return prev;
        }
        const next = [...prev];
        next[idx] = job;
        return next;
      }
      return [job, ...prev];
    });
    if (FINAL_STATUSES.has(job.status) && !notified.current.has(job.id)) {
      notified.current.add(job.id);
      const msg = job.message || (job.status === "success" ? "操作完成" : job.status === "failed" ? "操作失败" : "操作部分完成");
      if (job.status === "success") toast.success(msg);
      else if (job.status === "failed") toast.error(msg);
      else toast.warning(msg);
    }
  }, []);

  const trackJob = useCallback(
    (job: Job | null | undefined) => {
      if (job) upsert(job);
    },
    [upsert],
  );

  const dismissJob = useCallback((id: string) => {
    setJobs((prev) => prev.filter((j) => j.id !== id));
  }, []);

  useAppEvents((ev) => {
    if (ev.type === "job" && ev.payload?.id) {
      upsert(ev.payload as Job);
    } else if (ev.type === "resync") {
      api<{ jobs: Job[] }>("/api/jobs?active=true")
        .then((r) => {
          for (const j of r.jobs || []) upsert(j);
        })
        .catch(() => {});
    }
  });

  // 页面加载 / 刷新后恢复仍在运行的后台任务（例如刷新页面后继续显示进度）
  useEffect(() => {
    let alive = true;
    api<{ jobs: Job[] }>("/api/jobs?active=true")
      .then((r) => {
        if (!alive) return;
        for (const j of r.jobs || []) upsert(j);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [upsert]);

  // 兜底轮询：SSE 断线时也能继续刷新运行中任务的进度，并在任务结束后补收最终状态
  const hasRunning = jobs.some((j) => j.status === "running");
  useEffect(() => {
    if (!hasRunning) return;
    let alive = true;
    const tick = async () => {
      try {
        const r = await api<{ jobs: Job[] }>("/api/jobs?active=true");
        if (!alive) return;
        const active = r.jobs || [];
        const activeIds = new Set(active.map((j) => j.id));
        for (const j of active) {
          pollFailures.current.delete(j.id);
          upsert(j);
        }
        const missing = jobsRef.current.filter((j) => j.status === "running" && !activeIds.has(j.id));
        for (const j of missing) {
          if (!alive) return;
          try {
            const g = await api<{ job: Job }>(`/api/jobs/${j.id}`);
            pollFailures.current.delete(j.id);
            if (alive && g.job) upsert(g.job);
          } catch (err) {
            if (!alive) return;
            if (err instanceof ApiError && err.status === 404) {
              pollFailures.current.delete(j.id);
              upsert({
                ...j,
                status: "failed",
                current: "",
                message: "任务状态已不存在（可能已过期或被清理）",
                finishedAt: j.finishedAt || new Date().toISOString(),
              });
            } else {
              const count = (pollFailures.current.get(j.id) || 0) + 1;
              pollFailures.current.set(j.id, count);
              if (count >= 3) {
                pollFailures.current.delete(j.id);
                upsert({
                  ...j,
                  status: "failed",
                  current: "",
                  message: "无法获取任务状态，请稍后刷新页面重试",
                  finishedAt: j.finishedAt || new Date().toISOString(),
                });
              }
            }
          }
        }
      } catch {
        // 网络错误时下个周期重试
      }
    };
    const timer = window.setInterval(tick, 2000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [hasRunning, upsert]);

  // 成功任务在右下角停留 6 秒后自动收起；失败/部分成功保留到手动关闭
  const successIds = jobs
    .filter((j) => j.status === "success")
    .map((j) => j.id)
    .join(",");
  useEffect(() => {
    if (!successIds) return;
    const timers = successIds.split(",").map((id) =>
      window.setTimeout(() => setJobs((prev) => prev.filter((j) => j.id !== id)), 6000),
    );
    return () => timers.forEach((t) => window.clearTimeout(t));
  }, [successIds]);

  const value = useMemo(
    () => ({ jobs, trackJob, dismissJob }),
    [jobs, trackJob, dismissJob],
  );
  return <JobsContext.Provider value={value}>{children}</JobsContext.Provider>;
}
