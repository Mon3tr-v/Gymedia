import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Folder,
  FolderOpen,
  Loader2,
  PlayCircle,
  RefreshCw,
  Save,
  X,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { DirRef, SettingsData, StrmSource, StrmSyncStatus, StrmView } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { DirectoryPicker } from "@/components/DirectoryPicker";

function formatTime(iso?: string) {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString();
}

function ToggleRow({
  label,
  checked,
  onChange,
  disabled,
  className,
}: {
  label: string;
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <div
      className={`flex items-center justify-between gap-3 rounded-2xl border border-white/60 bg-white/40 px-4 py-3 ${className || ""}`}
    >
      <span className="text-sm font-medium text-slate-800">{label}</span>
      <Switch checked={checked} onCheckedChange={onChange} disabled={disabled} aria-label={label} />
    </div>
  );
}

export function StrmTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const s0 = settings.strm;
  const [dataDir, setDataDir] = useState(s0.dataDir);
  const [baseUrl, setBaseUrl] = useState(s0.baseUrl);
  const [localFontDir, setLocalFontDir] = useState(s0.localFontDir ?? "/fonts");
  const [sources, setSources] = useState<StrmSource[]>(s0.sources || []);
  const [syncFonts, setSyncFonts] = useState(s0.syncFonts);
  const [syncAudio, setSyncAudio] = useState(s0.syncAudio);
  const [syncExtras, setSyncExtras] = useState(s0.syncExtras);
  const [embedAssFonts, setEmbedAssFonts] = useState(s0.embedAssFonts ?? false);
  const [autoSyncLibrary, setAutoSyncLibrary] = useState(s0.autoSyncLibrary ?? true);
  const [embyUrl, setEmbyUrl] = useState(s0.embyUrl);
  const [embyDataDir, setEmbyDataDir] = useState(s0.embyDataDir);
  const [embyApiKey, setEmbyApiKey] = useState("");
  const [hasKey, setHasKey] = useState(s0.hasEmbyApiKey);
  const [keyMasked, setKeyMasked] = useState(s0.embyApiKeyMasked);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [status, setStatus] = useState<StrmSyncStatus | null>(null);
  const [startingSync, setStartingSync] = useState(false);

  useEffect(() => {
    setDataDir(s0.dataDir);
    setBaseUrl(s0.baseUrl);
    setLocalFontDir(s0.localFontDir ?? "/fonts");
    setSources(s0.sources || []);
    setSyncFonts(s0.syncFonts);
    setSyncAudio(s0.syncAudio);
    setSyncExtras(s0.syncExtras);
    setEmbedAssFonts(s0.embedAssFonts ?? false);
    setAutoSyncLibrary(s0.autoSyncLibrary ?? true);
    setEmbyUrl(s0.embyUrl);
    setEmbyDataDir(s0.embyDataDir);
    setHasKey(s0.hasEmbyApiKey);
    setKeyMasked(s0.embyApiKeyMasked);
  }, [settings.strm]);

  const loadStatus = useCallback(async () => {
    try {
      const st = await api<StrmSyncStatus>("/api/strm/status");
      setStatus(st);
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    loadStatus();
  }, [loadStatus]);

  useEffect(() => {
    if (!status?.running) return;
    const t = window.setInterval(loadStatus, 1500);
    return () => window.clearInterval(t);
  }, [status?.running, loadStatus]);

  const addSource = (dir: DirRef) => {
    if (sources.some((s) => s.id === dir.id)) {
      toast.info("该目录已添加");
      return;
    }
    if (sources.some((s) => s.name.toLowerCase() === dir.name.toLowerCase())) {
      toast.error("已存在同名目录，请移除后再添加");
      return;
    }
    setSources((prev) => [...prev, { id: dir.id, name: dir.name, path: dir.path }]);
  };

  const save = async (): Promise<boolean> => {
    setSaving(true);
    try {
      const r = await api<{ strm: StrmView }>("/api/settings/strm", {
        method: "PUT",
        body: {
          dataDir: dataDir.trim(),
          baseUrl: baseUrl.trim(),
          localFontDir: localFontDir.trim(),
          sources,
          syncFonts,
          syncAudio,
          syncExtras,
          embedAssFonts,
          autoSyncLibrary,
          embyUrl: embyUrl.trim(),
          embyDataDir: embyDataDir.trim(),
          embyApiKey: embyApiKey.trim() || null,
        },
      });
      onSaved({ strm: r.strm });
      setDataDir(r.strm.dataDir);
      setBaseUrl(r.strm.baseUrl);
      setLocalFontDir(r.strm.localFontDir ?? "/fonts");
      setSources(r.strm.sources || []);
      setSyncFonts(r.strm.syncFonts);
      setSyncAudio(r.strm.syncAudio);
      setSyncExtras(r.strm.syncExtras);
      setEmbedAssFonts(r.strm.embedAssFonts);
      setAutoSyncLibrary(r.strm.autoSyncLibrary);
      setEmbyUrl(r.strm.embyUrl);
      setEmbyDataDir(r.strm.embyDataDir);
      setEmbyApiKey("");
      setHasKey(r.strm.hasEmbyApiKey);
      setKeyMasked(r.strm.embyApiKeyMasked);
      toast.success("STRM 设置已保存");
      return true;
    } catch (e: any) {
      toast.error(e.message || "保存失败");
      return false;
    } finally {
      setSaving(false);
    }
  };

  const syncNow = async () => {
    setStartingSync(true);
    try {
      const ok = await save();
      if (!ok) return;
      const r = await api<{ started: boolean }>("/api/strm/sync", { method: "POST" });
      if (r.started) toast.success("已开始同步 STRM");
      else toast.info("同步正在进行中");
      await loadStatus();
    } catch (e: any) {
      toast.error(e.message || "启动同步失败");
    } finally {
      setStartingSync(false);
    }
  };

  const busy = saving || startingSync;
  const running = !!status?.running;
  const last = status?.last;
  const lastStats = last?.stats;

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <CardTitle className="flex items-center gap-2">
            <PlayCircle className="h-5 w-5 text-indigo-500" /> STRM 与播放
          </CardTitle>
          <div className="grid grid-cols-2 gap-2 sm:flex">
            <Button variant="outline" onClick={syncNow} disabled={busy || running}>
              {running || startingSync ? <Loader2 className="animate-spin" /> : <RefreshCw />} 立即同步
            </Button>
            <Button variant="gradient" onClick={save} disabled={busy}>
              {saving ? <Loader2 className="animate-spin" /> : <Save />} 保存
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-6">
          {/* 源目录 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <FolderOpen className="h-4 w-4 text-indigo-500" />
              <span className="text-sm font-semibold text-slate-900">源目录</span>
              <span className="rounded-full bg-white/70 px-2 py-0.5 text-[11px] font-medium text-slate-500">
                {sources.length}
              </span>
              <Button variant="outline" size="sm" className="ml-auto" onClick={() => setPickerOpen(true)}>
                <FolderOpen /> 添加目录
              </Button>
            </div>
            {sources.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-white/70 bg-white/30 px-4 py-6 text-center text-xs text-slate-400">
                未选择目录
              </div>
            ) : (
              <div className="space-y-2">
                {sources.map((s) => (
                  <div
                    key={s.id}
                    className="flex items-center gap-2.5 rounded-2xl border border-white/60 bg-white/40 px-3.5 py-2.5"
                  >
                    <Folder className="h-4 w-4 shrink-0 text-indigo-500" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-medium text-slate-800">{s.name}</div>
                      <div className="truncate font-mono text-[11px] text-slate-500">{s.path}</div>
                    </div>
                    <button
                      type="button"
                      title="移除"
                      onClick={() => setSources((prev) => prev.filter((x) => x.id !== s.id))}
                      className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white hover:text-rose-600"
                    >
                      <X className="h-4 w-4" />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* 同步内容 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <span className="text-sm font-semibold text-slate-900">同步内容</span>
              <label className="ml-auto flex cursor-pointer items-center gap-2 text-xs font-medium text-slate-600">
                入库后自动同步
                <Switch
                  checked={autoSyncLibrary}
                  onCheckedChange={setAutoSyncLibrary}
                  aria-label="入库后自动同步"
                />
              </label>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <ToggleRow label="字幕" checked={true} onChange={() => {}} disabled />
              <ToggleRow label="字体目录" checked={syncFonts} onChange={setSyncFonts} />
              <ToggleRow label="外部音轨" checked={syncAudio} onChange={setSyncAudio} />
              <ToggleRow label="NFO 与图片" checked={syncExtras} onChange={setSyncExtras} />
              <ToggleRow
                className="sm:col-span-2"
                label="ASS 内嵌字体"
                checked={embedAssFonts}
                onChange={setEmbedAssFonts}
              />
            </div>
          </section>

          {/* 数据目录与访问地址 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <span className="text-sm font-semibold text-slate-900">数据与访问</span>
            </div>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="space-y-2">
                <Label htmlFor="strm-data-dir" className="text-xs font-medium text-slate-500">
                  数据目录
                </Label>
                <Input
                  id="strm-data-dir"
                  value={dataDir}
                  onChange={(e) => setDataDir(e.target.value)}
                  placeholder="/data"
                  className="h-9 font-mono text-sm"
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor="strm-base-url" className="text-xs font-medium text-slate-500">
                  外部访问地址
                </Label>
                <Input
                  id="strm-base-url"
                  value={baseUrl}
                  onChange={(e) => setBaseUrl(e.target.value)}
                  placeholder="http://192.168.1.10:3000"
                  className="h-9 font-mono text-sm"
                />
              </div>
              <div className="space-y-2 sm:col-span-2">
                <Label htmlFor="strm-local-font-dir" className="text-xs font-medium text-slate-500">
                  本地字体目录
                </Label>
                <Input
                  id="strm-local-font-dir"
                  value={localFontDir}
                  onChange={(e) => setLocalFontDir(e.target.value)}
                  placeholder="/fonts"
                  className="h-9 font-mono text-sm"
                />
              </div>
            </div>
          </section>

          {/* Emby 反代 */}
          <section className="space-y-3">
            <div className="flex items-center gap-2 px-1">
              <span className="text-sm font-semibold text-slate-900">Emby 反代</span>
              <span className="ml-auto text-[11px] text-slate-400">反代端口 {s0.embyProxyPort}</span>
            </div>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div className="space-y-2">
                <Label htmlFor="emby-url" className="text-xs font-medium text-slate-500">
                  Emby 地址
                </Label>
                <Input
                  id="emby-url"
                  value={embyUrl}
                  onChange={(e) => setEmbyUrl(e.target.value)}
                  placeholder="http://192.168.1.10:8096"
                  className="h-9 font-mono text-sm"
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor="emby-key" className="text-xs font-medium text-slate-500">
                  Emby API Key（旧版兼容，可留空）
                </Label>
                <Input
                  id="emby-key"
                  type="password"
                  value={embyApiKey}
                  onChange={(e) => setEmbyApiKey(e.target.value)}
                  placeholder={hasKey ? keyMasked : "可留空（直链校验改用客户端 Emby Token）"}
                  autoComplete="off"
                  className="h-9 font-mono text-sm"
                />
                <p className="text-[11px] leading-relaxed text-slate-400">
                  直链 302/中继只使用调用方自己的 Emby Token 查询条目并鉴权，不再使用此 Key 绕过登录；此字段仅为旧配置兼容保留。
                </p>
              </div>
              <div className="space-y-2 sm:col-span-2">
                <Label htmlFor="emby-data-dir" className="text-xs font-medium text-slate-500">
                  Emby 数据目录
                </Label>
                <Input
                  id="emby-data-dir"
                  value={embyDataDir}
                  onChange={(e) => setEmbyDataDir(e.target.value)}
                  placeholder="留空表示与数据目录相同"
                  className="h-9 font-mono text-sm"
                />
              </div>
            </div>
          </section>

          {/* 同步状态 */}
          <section className="rounded-2xl border border-white/60 bg-white/40 px-4 py-3 text-xs">
            {running ? (
              <div className="flex items-center gap-2 text-slate-600">
                <Loader2 className="h-3.5 w-3.5 animate-spin text-indigo-500" /> 正在同步…
              </div>
            ) : last ? (
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                  {last.ok ? (
                    <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                  ) : (
                    <AlertTriangle className="h-3.5 w-3.5 text-amber-500" />
                  )}
                  <span className="font-medium text-slate-700">{last.message || (last.ok ? "同步完成" : "同步失败")}</span>
                  {last.finishedAt && <span className="text-slate-400">{formatTime(last.finishedAt)}</span>}
                </div>
                {lastStats && (
                  <div className="flex flex-wrap gap-x-3 gap-y-1 text-slate-500">
                    <span>视频 {lastStats.videos}</span>
                    <span>字幕 {lastStats.subtitles}</span>
                    {lastStats.fonts > 0 && <span>字体 {lastStats.fonts}</span>}
                    {lastStats.audio > 0 && <span>音轨 {lastStats.audio}</span>}
                    {lastStats.extras > 0 && <span>其他 {lastStats.extras}</span>}
                    {lastStats.embeddedSubtitles > 0 && (
                      <span>内嵌字幕 {lastStats.embeddedSubtitles}</span>
                    )}
                    {lastStats.embeddedFonts > 0 && <span>内嵌字体 {lastStats.embeddedFonts}</span>}
                    <span>写入 {lastStats.written}</span>
                    <span>跳过 {lastStats.skipped}</span>
                    <span>清理 {lastStats.removed}</span>
                  </div>
                )}
                {lastStats?.errors && lastStats.errors.length > 0 && (
                  <div className="space-y-0.5 text-rose-600">
                    {lastStats.errors.slice(0, 3).map((err, i) => (
                      <div key={i} className="break-all">
                        {err}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            ) : (
              <div className="text-slate-400">尚未同步</div>
            )}
          </section>
        </CardContent>
      </Card>

      <DirectoryPicker
        open={pickerOpen}
        onOpenChange={setPickerOpen}
        title="选择源目录"
        initialDir={null}
        onSelect={addSource}
      />
    </div>
  );
}
