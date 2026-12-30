import { useCallback, useEffect, useState } from "react";
import { Cloud, FolderCog, Globe2, Braces, SlidersHorizontal, Tags, PlayCircle } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { SettingsData } from "@/lib/types";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Loading } from "@/components/Loading";
import { CloudTab } from "@/components/settings/CloudTab";
import { DirsTab } from "@/components/settings/DirsTab";
import { TmdbTab } from "@/components/settings/TmdbTab";
import { NamingTab } from "@/components/settings/NamingTab";
import { ClassificationTab } from "@/components/settings/ClassificationTab";
import { StrmTab } from "@/components/settings/StrmTab";
import { ScanTab } from "@/components/settings/ScanTab";

export default function SettingsPage() {
  const [settings, setSettings] = useState<SettingsData | null>(null);
  const [loading, setLoading] = useState(true);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      setSettings(await api<SettingsData>("/api/settings"));
    } catch (e: any) {
      toast.error(e.message || "读取设置失败");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const applySaved = useCallback((patch: Partial<SettingsData>) => {
    setSettings((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  if (loading && !settings) {
    return <Loading className="min-h-[55vh]" />;
  }
  if (!settings) return null;

  return (
    <Tabs defaultValue="cloud" className="space-y-6">
      <TabsList className="flex w-full max-w-full !flex-nowrap justify-start overflow-x-auto p-1.5 [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden lg:inline-flex lg:!flex-wrap lg:overflow-visible">
        <TabsTrigger value="cloud">
          <Cloud className="h-4 w-4" /> 云盘账号
        </TabsTrigger>
        <TabsTrigger value="dirs">
          <FolderCog className="h-4 w-4" /> 目录配置
        </TabsTrigger>
        <TabsTrigger value="tmdb">
          <Globe2 className="h-4 w-4" /> TMDB 与代理
        </TabsTrigger>
        <TabsTrigger value="naming">
          <Braces className="h-4 w-4" /> 命名模板
        </TabsTrigger>
        <TabsTrigger value="classification">
          <Tags className="h-4 w-4" /> 分类规则
        </TabsTrigger>
        <TabsTrigger value="strm">
          <PlayCircle className="h-4 w-4" /> STRM 与播放
        </TabsTrigger>
        <TabsTrigger value="scan">
          <SlidersHorizontal className="h-4 w-4" /> 扫描规则
        </TabsTrigger>
      </TabsList>

      <TabsContent value="cloud" forceMount>
        <CloudTab guangya={settings.guangya} onChanged={(g) => applySaved({ guangya: g })} />
      </TabsContent>
      <TabsContent value="dirs" forceMount>
        <DirsTab settings={settings} onSaved={applySaved} />
      </TabsContent>
      <TabsContent value="tmdb" forceMount>
        <TmdbTab settings={settings} onSaved={applySaved} />
      </TabsContent>
      <TabsContent value="naming" forceMount>
        <NamingTab settings={settings} onSaved={applySaved} />
      </TabsContent>
      <TabsContent value="classification" forceMount>
        <ClassificationTab settings={settings} onSaved={applySaved} />
      </TabsContent>
      <TabsContent value="strm" forceMount>
        <StrmTab settings={settings} onSaved={applySaved} />
      </TabsContent>
      <TabsContent value="scan" forceMount>
        <ScanTab settings={settings} onSaved={applySaved} />
      </TabsContent>
    </Tabs>
  );
}
