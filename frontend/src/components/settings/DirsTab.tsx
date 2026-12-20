import { useEffect, useState } from "react";
import { FolderCog, FolderOpen, Loader2, Save, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { Directories, DirRef, SettingsData } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { DirectoryPicker } from "@/components/DirectoryPicker";

type DirKey = keyof Directories;

const ROWS: { key: DirKey; label: string }[] = [
  { key: "root", label: "根目录" },
  { key: "inbox", label: "收件箱" },
  { key: "staging", label: "中转站" },
  { key: "incomplete", label: "不完整" },
  { key: "failed", label: "失败项" },
  { key: "library", label: "媒体库" },
];

export function DirsTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const [dirs, setDirs] = useState<Directories>(settings.directories);
  const [pickerFor, setPickerFor] = useState<DirKey | null>(null);
  const [saving, setSaving] = useState(false);
  const [generating, setGenerating] = useState(false);

  useEffect(() => {
    setDirs(settings.directories);
  }, [settings.directories]);

  const choose = (d: DirRef) => {
    if (!pickerFor) return;
    setDirs((prev) => ({ ...prev, [pickerFor]: d }));
    setPickerFor(null);
  };

  const save = async () => {
    setSaving(true);
    try {
      const r = await api<{ directories: Directories }>("/api/settings/directories", {
        method: "PUT",
        body: dirs,
      });
      onSaved({ directories: r.directories });
      toast.success("目录配置已保存");
    } catch (e: any) {
      toast.error(e.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  const generateDefaults = async () => {
    if (!dirs.root?.id) {
      toast.error("请先选择云盘根目录并保存");
      return;
    }
    setGenerating(true);
    try {
      const r = await api<{ directories: Directories }>("/api/cloud/default-dirs", {
        method: "POST",
        body: { root: dirs.root },
      });
      setDirs(r.directories);
      onSaved({ directories: r.directories });
      toast.success("已在根目录下生成默认标准目录（inbox / staging / incomplete / failed / library）");
    } catch (e: any) {
      toast.error(e.message || "生成标准目录失败");
    } finally {
      setGenerating(false);
    }
  };

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <div>
            <CardTitle className="flex items-center gap-2">
              <FolderCog className="h-5 w-5 text-indigo-500" /> 目录配置
            </CardTitle>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button variant="gradient" onClick={generateDefaults} disabled={generating}>
              {generating ? <Loader2 className="animate-spin" /> : <Sparkles />}
              生成默认目录
            </Button>
            <Button onClick={save} disabled={saving} variant="outline">
              {saving ? <Loader2 className="animate-spin" /> : <Save />}
              保存
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-4">
          {ROWS.map((row) => {
            const cur = dirs[row.key];
            return (
              <div
                key={row.key}
                className="flex flex-col gap-3 rounded-2xl border border-white/60 bg-white/45 p-4 sm:flex-row sm:items-center"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2 text-sm font-semibold text-slate-900">{row.label}</div>
                  <div className="mt-2 flex items-center gap-2 text-xs">
                    {cur ? (
                      <>
                        <Badge variant="success">已配置</Badge>
                        <span className="truncate font-mono text-slate-700">{cur.path}</span>
                        <span className="hidden truncate text-slate-400 sm:inline">（ID: {cur.id}）</span>
                      </>
                    ) : (
                      <Badge variant="warning">未配置</Badge>
                    )}
                  </div>
                </div>
                <Button variant="outline" size="sm" onClick={() => setPickerFor(row.key)}>
                  <FolderOpen /> 选择目录
                </Button>
              </div>
            );
          })}
        </CardContent>
      </Card>

      <DirectoryPicker
        open={pickerFor !== null}
        onOpenChange={(o) => !o && setPickerFor(null)}
        title={`选择目录：${ROWS.find((r) => r.key === pickerFor)?.label || ""}`}
        initialDir={(pickerFor ? dirs[pickerFor] : null) || null}
        onSelect={choose}
      />
    </div>
  );
}
