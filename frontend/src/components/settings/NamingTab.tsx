import { useCallback, useEffect, useRef, useState } from "react";
import { Braces, CheckCircle2, Loader2, RotateCcw, Save, XCircle } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import type { NamingSettings, SettingsData } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

const DEFAULT_NAMING: NamingSettings = {
  movieFolder: "{title} ({year}) [tmdb-{tmdbid}]",
  movieFile: "{title} ({year}) - {resolution} {video_codec} {audio_codec} {hdr}",
  collectionFolder: "{collection} [tmdb-{collection_tmdbid}]",
  collectionMovieFolder: "{title} ({year}) [tmdb-{tmdbid}]",
  tvFolder: "{title} ({year}) [tmdb-{tmdbid}]",
  seasonFolder: "Season {season:02}",
  episodeFile: "{title} - S{season:02}E{episode:02} - {episode_title} - {resolution} {video_codec} {audio_codec} {hdr}",
};

type NamingKey = keyof NamingSettings;

const FIELDS: { key: NamingKey; label: string; scope: "目录" | "文件" }[] = [
  { key: "movieFolder", label: "电影目录模板", scope: "目录" },
  { key: "movieFile", label: "电影文件模板", scope: "文件" },
  { key: "collectionFolder", label: "合集目录模板", scope: "目录" },
  { key: "collectionMovieFolder", label: "合集内电影目录模板", scope: "目录" },
  { key: "tvFolder", label: "剧集目录模板", scope: "目录" },
  { key: "seasonFolder", label: "季目录模板", scope: "目录" },
  { key: "episodeFile", label: "剧集文件模板", scope: "文件" },
];

interface TokenInfo {
  name: string;
  example: string;
  description: string;
  scopes: string[];
}

interface PreviewResult {
  ok: boolean;
  value?: string;
  error?: string;
}

export function NamingTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const [naming, setNaming] = useState<NamingSettings>(settings.naming);
  const [tokens, setTokens] = useState<TokenInfo[]>([]);
  const [preview, setPreview] = useState<Record<string, PreviewResult>>({});
  const [active, setActive] = useState<NamingKey>("movieFile");
  const [saving, setSaving] = useState(false);
  const saveTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    setNaming(settings.naming);
  }, [settings.naming]);

  useEffect(() => {
    api<{ tokens: TokenInfo[] }>("/api/naming/tokens")
      .then((r) => setTokens(r.tokens || []))
      .catch(() => {});
  }, []);

  const runPreview = useCallback(async (n: NamingSettings) => {
    try {
      const r = await api<{ results: Record<string, PreviewResult> }>("/api/naming/preview", {
        method: "POST",
        body: { naming: n },
      });
      setPreview(r.results || {});
    } catch {
      // 预览失败不打断编辑
    }
  }, []);

  useEffect(() => {
    if (saveTimer.current) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => runPreview(naming), 350);
    return () => {
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
    };
  }, [naming, runPreview]);

  const activeField = FIELDS.find((f) => f.key === active)!;

  const insertToken = (t: TokenInfo) => {
    const ok = activeField.scope === "文件" ? t.scopes.includes("file") : t.scopes.includes("folder");
    if (!ok) {
      toast.warning(`{${t.name}} 不能用于${activeField.scope}模板`);
      return;
    }
    setNaming((prev) => ({ ...prev, [active]: prev[active] + `{${t.name}}` }));
  };

  const resetDefaults = () => {
    setNaming(DEFAULT_NAMING);
    toast.success("已恢复默认模板");
  };

  const save = async () => {
    setSaving(true);
    try {
      const r = await api<{ naming: NamingSettings }>("/api/settings/naming", {
        method: "PUT",
        body: naming,
      });
      onSaved({ naming: r.naming });
      setNaming(r.naming);
      toast.success("命名模板已保存");
    } catch (e: any) {
      toast.error(e.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_320px] lg:items-start">
      {/* 左：模板输入 */}
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <CardTitle className="flex items-center gap-2">
            <Braces className="h-5 w-5 text-indigo-500" /> 命名模板
          </CardTitle>
          <div className="flex flex-wrap gap-2">
            <Button variant="ghost" onClick={resetDefaults}>
              <RotateCcw /> 恢复默认
            </Button>
            <Button variant="gradient" onClick={save} disabled={saving}>
              {saving ? <Loader2 className="animate-spin" /> : <Save />} 保存
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-4">
          {FIELDS.map((f) => {
            const res = preview[f.key];
            const isActive = active === f.key;
            return (
              <div
                key={f.key}
                className={cn(
                  "rounded-2xl border p-4 transition",
                  isActive ? "border-indigo-200 bg-white/60" : "border-white/60 bg-white/40",
                )}
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-semibold text-slate-900">{f.label}</span>
                  <span className="rounded-md bg-white/70 px-1.5 py-0.5 text-[10px] font-medium text-slate-500">
                    {f.scope}
                  </span>
                </div>
                <Input
                  className="mt-2.5 font-mono text-[13px]"
                  value={naming[f.key]}
                  onFocus={() => setActive(f.key)}
                  onChange={(e) => setNaming((prev) => ({ ...prev, [f.key]: e.target.value }))}
                />
                <div className="mt-2 flex items-start gap-1.5 text-xs">
                  {res ? (
                    res.ok ? (
                      <>
                        <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-500" />
                        <span className="break-all font-mono text-emerald-700">{res.value}</span>
                      </>
                    ) : (
                      <>
                        <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-rose-500" />
                        <span className="text-rose-600">{res.error}</span>
                      </>
                    )
                  ) : (
                    <span className="text-slate-400">…</span>
                  )}
                </div>
              </div>
            );
          })}
        </CardContent>
      </Card>

      {/* 右：Token 列表（简短的示例预览） */}
      <Card className="lg:sticky lg:top-6">
        <CardHeader className="flex-row items-center justify-between space-y-0 pb-4">
          <CardTitle className="flex items-center gap-2 text-base">
            <Braces className="h-4 w-4 text-indigo-500" /> Token
          </CardTitle>
          <span className="max-w-[160px] truncate text-xs text-slate-500">{activeField.label}</span>
        </CardHeader>
        <CardContent className="max-h-[calc(100vh-210px)] overflow-y-auto px-4 pb-4 pt-0">
          <div className="grid gap-1">
            {tokens.map((t) => {
              const scopeOk =
                activeField.scope === "文件" ? t.scopes.includes("file") : t.scopes.includes("folder");
              return (
                <button
                  key={t.name}
                  type="button"
                  onClick={() => insertToken(t)}
                  title={t.description}
                  className={cn(
                    "flex w-full items-center justify-between gap-2 rounded-xl border border-transparent px-2.5 py-1.5 text-left transition hover:bg-white/80",
                    !scopeOk && "opacity-35",
                  )}
                >
                  <span className="truncate font-mono text-[12px] text-slate-700">{`{${t.name}}`}</span>
                  <span className="max-w-[130px] shrink-0 truncate rounded-md bg-white/70 px-1.5 py-0.5 text-[11px] text-indigo-600">
                    {t.example}
                  </span>
                </button>
              );
            })}
          </div>
        </CardContent>
      </Card>
    </div>
  );
}
