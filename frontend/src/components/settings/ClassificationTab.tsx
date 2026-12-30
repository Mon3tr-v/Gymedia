import { useEffect, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Film,
  Loader2,
  Plus,
  RotateCcw,
  Save,
  Tags,
  Trash2,
  Tv,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import type { ClassificationRule, ClassificationSettings, SettingsData } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type Kind = "movie" | "tv";

function emptyRule(): ClassificationRule {
  return {
    name: "",
    genreIds: "",
    originalLanguage: "",
    productionCountries: "",
    originCountry: "",
    keywords: "",
  };
}

function CondField({
  label,
  value,
  placeholder,
  onChange,
}: {
  label: string;
  value: string;
  placeholder: string;
  onChange: (v: string) => void;
}) {
  return (
    <div className="space-y-1.5">
      <Label className="text-xs font-medium text-slate-500">{label}</Label>
      <Input
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="h-9 font-mono text-xs"
      />
    </div>
  );
}

function isCatchAll(rule: ClassificationRule): boolean {
  return (
    !rule.genreIds.trim() &&
    !rule.originalLanguage.trim() &&
    !rule.productionCountries.trim() &&
    !rule.originCountry.trim() &&
    !rule.keywords.trim()
  );
}

function RuleEditor({
  kind,
  rule,
  index,
  total,
  onChange,
  onMove,
  onRemove,
}: {
  kind: Kind;
  rule: ClassificationRule;
  index: number;
  total: number;
  onChange: (patch: Partial<ClassificationRule>) => void;
  onMove: (delta: number) => void;
  onRemove: () => void;
}) {
  const isMovie = kind === "movie";
  const iconBtn =
    "flex h-7 w-7 items-center justify-center rounded-lg text-slate-400 transition hover:bg-white hover:text-slate-700 disabled:pointer-events-none disabled:opacity-30";
  return (
    <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-white/80 text-[11px] font-semibold text-slate-500">
          {index + 1}
        </span>
        <Input
          value={rule.name}
          onChange={(e) => onChange({ name: e.target.value })}
          placeholder={isMovie ? "分类名（目录名）" : "分类名（目录名）"}
          className="h-9 min-w-0 flex-1 basis-40 font-medium sm:max-w-[240px]"
        />
        {isCatchAll(rule) && (
          <span className="rounded-full bg-amber-50 px-2 py-0.5 text-[11px] font-medium text-amber-700">兜底</span>
        )}
        <div className="ml-auto flex items-center gap-0.5">
          <button type="button" title="上移" className={iconBtn} disabled={index === 0} onClick={() => onMove(-1)}>
            <ArrowUp className="h-4 w-4" />
          </button>
          <button
            type="button"
            title="下移"
            className={iconBtn}
            disabled={index === total - 1}
            onClick={() => onMove(1)}
          >
            <ArrowDown className="h-4 w-4" />
          </button>
          <button type="button" title="删除" className={cn(iconBtn, "hover:text-rose-600")} onClick={onRemove}>
            <Trash2 className="h-4 w-4" />
          </button>
        </div>
      </div>
      <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
        <CondField
          label="类型 ID"
          value={rule.genreIds}
          placeholder="99,-10402"
          onChange={(v) => onChange({ genreIds: v })}
        />
        <CondField
          label="原语言"
          value={rule.originalLanguage}
          placeholder="zh,cn"
          onChange={(v) => onChange({ originalLanguage: v })}
        />
        {isMovie ? (
          <CondField
            label="制作国家"
            value={rule.productionCountries}
            placeholder="US,GB,CN"
            onChange={(v) => onChange({ productionCountries: v })}
          />
        ) : (
          <CondField
            label="来源国家/地区"
            value={rule.originCountry}
            placeholder="CN,TW,HK"
            onChange={(v) => onChange({ originCountry: v })}
          />
        )}
        <CondField
          label="关键词"
          value={rule.keywords}
          placeholder="concert film,concert"
          onChange={(v) => onChange({ keywords: v })}
        />
      </div>
    </div>
  );
}

export function ClassificationTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const [cfg, setCfg] = useState<ClassificationSettings>(settings.classification);
  const [saving, setSaving] = useState(false);
  const [resetting, setResetting] = useState(false);

  useEffect(() => {
    setCfg(settings.classification);
  }, [settings.classification]);

  const updateList = (kind: Kind, fn: (list: ClassificationRule[]) => ClassificationRule[]) => {
    setCfg((prev) => ({ ...prev, [kind]: fn(prev[kind] || []) }));
  };

  const addRule = (kind: Kind) => updateList(kind, (list) => [...list, emptyRule()]);

  const save = async () => {
    for (const kind of ["movie", "tv"] as Kind[]) {
      const label = kind === "movie" ? "电影" : "剧集";
      const seen = new Set<string>();
      for (let i = 0; i < cfg[kind].length; i++) {
        const name = cfg[kind][i].name.trim();
        if (!name) {
          toast.error(`${label}第 ${i + 1} 条分类：分类名不能为空`);
          return;
        }
        const key = name.toLowerCase();
        if (seen.has(key)) {
          toast.error(`${label}分类名「${name}」重复`);
          return;
        }
        seen.add(key);
      }
    }
    setSaving(true);
    try {
      const payload: ClassificationSettings = {
        movie: cfg.movie.map((r) => ({
          name: r.name.trim(),
          genreIds: r.genreIds.trim(),
          originalLanguage: r.originalLanguage.trim(),
          productionCountries: r.productionCountries.trim(),
          originCountry: r.originCountry.trim(),
          keywords: r.keywords.trim(),
        })),
        tv: cfg.tv.map((r) => ({
          name: r.name.trim(),
          genreIds: r.genreIds.trim(),
          originalLanguage: r.originalLanguage.trim(),
          productionCountries: r.productionCountries.trim(),
          originCountry: r.originCountry.trim(),
          keywords: r.keywords.trim(),
        })),
      };
      const r = await api<{ classification: ClassificationSettings }>("/api/settings/classification", {
        method: "PUT",
        body: payload,
      });
      onSaved({ classification: r.classification });
      setCfg(r.classification);
      toast.success("分类规则已保存");
    } catch (e: any) {
      toast.error(e.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  const reset = async () => {
    setResetting(true);
    try {
      const r = await api<{ classification: ClassificationSettings }>("/api/settings/classification/reset", {
        method: "POST",
      });
      onSaved({ classification: r.classification });
      setCfg(r.classification);
      toast.success("已恢复默认分类");
    } catch (e: any) {
      toast.error(e.message || "恢复默认失败");
    } finally {
      setResetting(false);
    }
  };

  const renderSection = (kind: Kind) => {
    const isMovie = kind === "movie";
    const list = cfg[kind] || [];
    const title = isMovie ? "电影分类" : "剧集分类";
    const Icon = isMovie ? Film : Tv;
    return (
      <section className="space-y-3">
        <div className="flex items-center gap-2 px-1">
          <Icon className="h-4 w-4 text-indigo-500" />
          <span className="text-sm font-semibold text-slate-900">{title}</span>
          <span className="rounded-full bg-white/70 px-2 py-0.5 text-[11px] font-medium text-slate-500">
            {list.length}
          </span>
        </div>
        {list.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-white/70 bg-white/30 px-4 py-6 text-center text-xs text-slate-400">
            未启用
          </div>
        ) : (
          <div className="space-y-3">
            {list.map((rule, idx) => (
              <RuleEditor
                key={idx}
                kind={kind}
                rule={rule}
                index={idx}
                total={list.length}
                onChange={(patch) =>
                  updateList(kind, (l) => l.map((item, i) => (i === idx ? { ...item, ...patch } : item)))
                }
                onMove={(delta) =>
                  updateList(kind, (l) => {
                    const next = [...l];
                    const j = idx + delta;
                    if (j < 0 || j >= next.length) return l;
                    [next[idx], next[j]] = [next[j], next[idx]];
                    return next;
                  })
                }
                onRemove={() => updateList(kind, (l) => l.filter((_, i) => i !== idx))}
              />
            ))}
          </div>
        )}
        <Button variant="outline" size="sm" onClick={() => addRule(kind)}>
          <Plus /> 添加{isMovie ? "电影" : "剧集"}分类
        </Button>
      </section>
    );
  };

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader className="flex-col gap-3 sm:flex-row sm:items-center sm:justify-between sm:space-y-0">
          <CardTitle className="flex items-center gap-2">
            <Tags className="h-5 w-5 text-indigo-500" /> 分类规则
          </CardTitle>
          <div className="grid grid-cols-2 gap-2 sm:flex">
            <Button variant="ghost" onClick={reset} disabled={resetting || saving}>
              {resetting ? <Loader2 className="animate-spin" /> : <RotateCcw />} 恢复默认
            </Button>
            <Button variant="gradient" onClick={save} disabled={saving || resetting}>
              {saving ? <Loader2 className="animate-spin" /> : <Save />} 保存
            </Button>
          </div>
        </CardHeader>
        <CardContent className="space-y-6">
          {renderSection("movie")}
          <div className="h-px bg-white/70" />
          {renderSection("tv")}
        </CardContent>
      </Card>
    </div>
  );
}
