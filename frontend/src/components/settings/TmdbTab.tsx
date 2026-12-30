import { useEffect, useState } from "react";
import { Globe2, Loader2, Save, TestTube2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import type { SettingsData, TmdbView } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";

const REGIONS = [
  { value: "CN", label: "中国大陆（CN）" },
  { value: "US", label: "美国（US）" },
  { value: "HK", label: "中国香港（HK）" },
  { value: "TW", label: "中国台湾（TW）" },
  { value: "JP", label: "日本（JP）" },
  { value: "GB", label: "英国（GB）" },
  { value: "KR", label: "韩国（KR）" },
  { value: "FR", label: "法国（FR）" },
  { value: "DE", label: "德国（DE）" },
];

export function TmdbTab({
  settings,
  onSaved,
}: {
  settings: SettingsData;
  onSaved: (next: Partial<SettingsData>) => void;
}) {
  const t0 = settings.tmdb;
  const [apiKey, setApiKey] = useState("");
  const [language, setLanguage] = useState(t0.language);
  const [region, setRegion] = useState(t0.region);
  const [proxyEnabled, setProxyEnabled] = useState(t0.proxy.enabled);
  const [scheme, setScheme] = useState(t0.proxy.scheme || "http");
  const [host, setHost] = useState(t0.proxy.host || "");
  const [port, setPort] = useState(t0.proxy.port ? String(t0.proxy.port) : "7890");
  const [username, setUsername] = useState(t0.proxy.username || "");
  const [password, setPassword] = useState("");
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);

  useEffect(() => {
    setLanguage(t0.language);
    setRegion(t0.region);
    setProxyEnabled(t0.proxy.enabled);
    setScheme(t0.proxy.scheme || "http");
    setHost(t0.proxy.host || "");
    setPort(t0.proxy.port ? String(t0.proxy.port) : "7890");
    setUsername(t0.proxy.username || "");
  }, [t0]);

  const save = async () => {
    setSaving(true);
    try {
      const r = await api<{ tmdb: TmdbView }>("/api/settings/tmdb", {
        method: "PUT",
        body: {
          apiKey,
          language: language.trim(),
          region: region.trim(),
          proxy: {
            enabled: proxyEnabled,
            scheme,
            host: host.trim(),
            port: Number(port) || 0,
            username: username.trim(),
            password,
          },
        },
      });
      onSaved({ tmdb: r.tmdb });
      setApiKey("");
      setPassword("");
      toast.success("TMDB 设置已保存");
    } catch (e: any) {
      toast.error(e.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  const test = async () => {
    setTesting(true);
    try {
      // 保存当前表单后再测试，保证测试的是界面上的最新配置
      const saved = await api<{ tmdb: TmdbView }>("/api/settings/tmdb", {
        method: "PUT",
        body: {
          apiKey,
          language: language.trim(),
          region: region.trim(),
          proxy: {
            enabled: proxyEnabled,
            scheme,
            host: host.trim(),
            port: Number(port) || 0,
            username: username.trim(),
            password,
          },
        },
      });
      onSaved({ tmdb: saved.tmdb });
      setApiKey("");
      setPassword("");
      const r = await api<{ ok: boolean; message: string }>("/api/settings/tmdb/test", { method: "POST" });
      if (r.ok) toast.success(r.message || "TMDB 连接成功");
      else toast.error(r.message || "TMDB 连接失败");
    } catch (e: any) {
      toast.error(e.message || "测试失败");
    } finally {
      setTesting(false);
    }
  };

  const regions = REGIONS.some((r) => r.value === region)
    ? REGIONS
    : [...REGIONS, { value: region, label: region }];

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <Globe2 className="h-5 w-5 text-indigo-500" /> TMDB
          </CardTitle>
        </CardHeader>
        <CardContent className="space-y-5">
          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            <div className="space-y-2">
              <Label htmlFor="tmdb-key">API Key / 读访问令牌</Label>
              <Input
                id="tmdb-key"
                type="password"
                value={apiKey}
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={t0.hasApiKey ? t0.apiKeyMasked : "API Key"}
                autoComplete="off"
              />
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-2">
                <Label>语言</Label>
                <Input value={language} onChange={(e) => setLanguage(e.target.value)} placeholder="zh-CN" />
              </div>
              <div className="space-y-2">
                <Label>地区</Label>
                <Select value={region} onValueChange={setRegion}>
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {regions.map((r) => (
                      <SelectItem key={r.value} value={r.value}>
                        {r.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          </div>

          <div className="rounded-2xl border border-white/60 bg-white/40 p-4">
            <div className="flex items-center justify-between">
              <div className="text-sm font-semibold text-slate-900">网络代理</div>
              <Switch
                checked={proxyEnabled}
                onCheckedChange={setProxyEnabled}
                aria-label="启用网络代理"
              />
            </div>
            {proxyEnabled && (
              <div className="mt-4 grid grid-cols-1 gap-4 md:grid-cols-2">
                <div className="space-y-2">
                  <Label>协议</Label>
                  <Select value={scheme} onValueChange={setScheme}>
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="http">HTTP</SelectItem>
                      <SelectItem value="https">HTTPS</SelectItem>
                      <SelectItem value="socks5">SOCKS5</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                <div className="grid grid-cols-3 gap-2">
                  <div className="col-span-2 space-y-2">
                    <Label>主机</Label>
                    <Input value={host} onChange={(e) => setHost(e.target.value)} placeholder="127.0.0.1" />
                  </div>
                  <div className="space-y-2">
                    <Label>端口</Label>
                    <Input value={port} onChange={(e) => setPort(e.target.value)} placeholder="7890" inputMode="numeric" />
                  </div>
                </div>
                <div className="space-y-2">
                  <Label>用户名</Label>
                  <Input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" />
                </div>
                <div className="space-y-2">
                  <Label>密码</Label>
                  <Input
                    type="password"
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                    placeholder={t0.proxy.hasPassword ? "已保存" : ""}
                    autoComplete="new-password"
                  />
                </div>
              </div>
            )}
          </div>

          <div className="flex flex-wrap gap-2">
            <Button variant="gradient" onClick={save} disabled={saving}>
              {saving ? <Loader2 className="animate-spin" /> : <Save />} 保存
            </Button>
            <Button variant="outline" onClick={test} disabled={testing}>
              {testing ? <Loader2 className="animate-spin" /> : <TestTube2 />} 测试连接
            </Button>
          </div>
        </CardContent>
      </Card>
    </div>
  );
}
