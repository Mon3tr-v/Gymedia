import { useEffect, useState } from "react";
import {
  FolderX,
  Loader2,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  SlidersHorizontal,
  Target,
  Terminal,
  Timer,
  X,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { ScanSettings, SettingsData } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

export function ScanTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const s0 = settings.scan;
  const [skipDirs, setSkipDirs] = useState<string[]>(s0.skipDirs);
  const [tagInput, setTagInput] = useState("");
  const [minScore, setMinScore] = useState(String(s0.minMatchScore));
  const [ffprobePath, setFfprobePath] = useState(s0.ffprobePath);
  const [timeoutSecs, setTimeoutSecs] = useState(String(s0.probeTimeoutSecs));
  const [refreshHours, setRefreshHours] = useState(String(s0.refreshHours));
  const [saving, setSaving] = useState(false);
  const [defaults, setDefaults] = useState<ScanSettings | null>(null);

  useEffect(() => {
    api<{ scan?: ScanSettings }>("/api/settings/defaults")
      .then((r) => setDefaults(r.scan || null))
      .catch(() => {});
  }, []);

  useEffect(() => {
    setSkipDirs(s0.skipDirs);
    setMinScore(String(s0.minMatchScore));
    setFfprobePath(s0.ffprobePath);
    setTimeoutSecs(String(s0.probeTimeoutSecs));
    setRefreshHours(String(s0.refreshHours));
  }, [s0]);

  const addTag = () => {
    const v = tagInput.trim();
    if (!v) return;
    if (skipDirs.some((d) => d.toLowerCase() === v.toLowerCase())) {
      setTagInput("");
      return;
    }
    setSkipDirs((prev) => [...prev, v]);
    setTagInput("");
  };

  const resetDefaults = () => {
    if (!defaults) {
      toast.error("默认规则尚未加载，请稍后重试");
      return;
    }
    setSkipDirs(defaults.skipDirs);
    setTagInput("");
    setMinScore(String(defaults.minMatchScore));
    setFfprobePath(defaults.ffprobePath);
    setTimeoutSecs(String(defaults.probeTimeoutSecs));
    setRefreshHours(String(defaults.refreshHours));
    toast.success("已恢复默认规则");
  };

  const save = async () => {
    const payload: ScanSettings = {
      skipDirs,
      minMatchScore: Number(minScore),
      ffprobePath: ffprobePath.trim() || "ffprobe",
      probeTimeoutSecs: Number(timeoutSecs) || 90,
      refreshHours: Number(refreshHours) || 6,
    };
    if (Number.isNaN(payload.minMatchScore) || payload.minMatchScore < 0 || payload.minMatchScore > 1) {
      toast.error("最低匹配度需为 0–1 之间的数字");
      return;
    }
    setSaving(true);
    try {
      const r = await api<{ scan: ScanSettings }>("/api/settings/scan", { method: "PUT", body: payload });
      onSaved({ scan: r.scan });
      toast.success("扫描规则已保存");
    } catch (e: any) {
      toast.error(e.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  const scoreNum = Number(minScore);
  const sliderVal = Number.isFinite(scoreNum) ? Math.min(1, Math.max(0, scoreNum)) : 0.72;

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <CardTitle className="flex items-center gap-2">
            <SlidersHorizontal className="h-5 w-5 text-indigo-500" /> 扫描规则
          </CardTitle>
          <div className="grid grid-cols-2 gap-2 sm:flex">
            <Button variant="ghost" onClick={resetDefaults}>
              <RotateCcw /> 恢复默认
            </Button>
            <Button variant="gradient" onClick={save} disabled={saving}>
              {saving ? <Loader2 className="animate-spin" /> : <Save />} 保存
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-6">
          {/* 跳过目录 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <FolderX className="h-4 w-4 text-indigo-500" />
              <span className="text-sm font-semibold text-slate-900">跳过目录</span>
              <span className="rounded-full bg-white/70 px-2 py-0.5 text-[11px] font-medium text-slate-500">
                {skipDirs.length}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-2 rounded-2xl border border-white/60 bg-white/40 p-3.5">
              {skipDirs.map((d, i) => (
                <span
                  key={`${d}-${i}`}
                  className="inline-flex items-center gap-1 rounded-full border border-white/70 bg-white/80 py-1 pl-3 pr-1.5 text-xs font-medium text-slate-700 shadow-sm"
                >
                  {d}
                  <button
                    type="button"
                    aria-label={`移除 ${d}`}
                    onClick={() => setSkipDirs((prev) => prev.filter((_, idx) => idx !== i))}
                    className="rounded-full p-0.5 text-slate-400 transition hover:bg-rose-50 hover:text-rose-600"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              ))}

              <div className="inline-flex items-center gap-1 rounded-full border border-dashed border-slate-300 bg-white/40 py-1 pl-3 pr-1 transition focus-within:border-indigo-300 focus-within:bg-white/70">
                <input
                  value={tagInput}
                  onChange={(e) => setTagInput(e.target.value)}
                  placeholder="添加目录"
                  className="h-6 w-24 bg-transparent text-xs text-slate-800 outline-none placeholder:text-slate-400"
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      addTag();
                    }
                  }}
                />
                <button
                  type="button"
                  aria-label="添加跳过目录"
                  onClick={addTag}
                  disabled={!tagInput.trim()}
                  className="flex h-6 w-6 items-center justify-center rounded-full bg-indigo-500 text-white transition hover:bg-indigo-600 disabled:bg-slate-200 disabled:text-slate-400"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          </section>

          {/* 匹配与探测参数 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <Target className="h-4 w-4 text-indigo-500" />
              <span className="text-sm font-semibold text-slate-900">匹配与探测</span>
            </div>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
                <div className="flex items-center gap-2">
                  <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-indigo-50 text-indigo-500">
                    <Target className="h-4 w-4" />
                  </div>
                  <Label htmlFor="min-score" className="text-xs font-medium text-slate-500">
                    最低 TMDB 匹配度
                  </Label>
                </div>
                <div className="mt-3 flex items-center gap-3">
                  <input
                    type="range"
                    min={0}
                    max={1}
                    step={0.01}
                    value={sliderVal}
                    onChange={(e) => setMinScore(Number(e.target.value).toFixed(2))}
                    className="h-1.5 min-w-0 flex-1 cursor-pointer accent-indigo-500"
                    aria-label="最低 TMDB 匹配度滑块"
                  />
                  <Input
                    id="min-score"
                    value={minScore}
                    onChange={(e) => setMinScore(e.target.value)}
                    placeholder="0.72"
                    inputMode="decimal"
                    className="h-9 w-20 shrink-0 text-center font-mono text-sm"
                  />
                </div>
              </div>

              <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
                <div className="flex items-center gap-2">
                  <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-indigo-50 text-indigo-500">
                    <Terminal className="h-4 w-4" />
                  </div>
                  <Label htmlFor="ffprobe" className="text-xs font-medium text-slate-500">
                    ffprobe 路径
                  </Label>
                </div>
                <Input
                  id="ffprobe"
                  value={ffprobePath}
                  onChange={(e) => setFfprobePath(e.target.value)}
                  placeholder="ffprobe"
                  className="mt-3 h-9 font-mono text-sm"
                />
              </div>

              <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
                <div className="flex items-center gap-2">
                  <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-indigo-50 text-indigo-500">
                    <Timer className="h-4 w-4" />
                  </div>
                  <Label htmlFor="timeout" className="text-xs font-medium text-slate-500">
                    探测超时
                  </Label>
                </div>
                <div className="relative mt-3">
                  <Input
                    id="timeout"
                    value={timeoutSecs}
                    onChange={(e) => setTimeoutSecs(e.target.value)}
                    placeholder="90"
                    inputMode="numeric"
                    className="h-9 pr-10 font-mono text-sm"
                  />
                  <span className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-xs text-slate-400">
                    秒
                  </span>
                </div>
              </div>

              <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
                <div className="flex items-center gap-2">
                  <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-indigo-50 text-indigo-500">
                    <RefreshCw className="h-4 w-4" />
                  </div>
                  <Label htmlFor="refresh" className="text-xs font-medium text-slate-500">
                    自动刷新间隔
                  </Label>
                </div>
                <div className="relative mt-3">
                  <Input
                    id="refresh"
                    value={refreshHours}
                    onChange={(e) => setRefreshHours(e.target.value)}
                    placeholder="6"
                    inputMode="numeric"
                    className="h-9 pr-12 font-mono text-sm"
                  />
                  <span className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-xs text-slate-400">
                    小时
                  </span>
                </div>
              </div>
            </div>
          </section>
        </CardContent>
      </Card>
    </div>
  );
}
