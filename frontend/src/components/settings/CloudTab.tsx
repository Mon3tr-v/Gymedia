import { useEffect, useRef, useState } from "react";
import { QRCodeSVG } from "qrcode.react";
import { CheckCircle2, Cloud, Loader2, LogOut, MessageSquareText, QrCode, RefreshCw } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { formatTime } from "@/lib/utils";
import type { GuangyaView } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

interface QrStartResp {
  deviceCode: string;
  userCode: string;
  verificationUri: string;
  verificationUriComplete: string;
  interval: number;
  expiresIn: number;
}

export function CloudTab({
  guangya,
  onChanged,
}: {
  guangya: GuangyaView;
  onChanged: (g: GuangyaView) => void;
}) {
  const [mode, setMode] = useState<"qr" | "sms">("qr");
  // QR login
  const [qr, setQr] = useState<QrStartResp | null>(null);
  const [qrStatus, setQrStatus] = useState<"idle" | "loading" | "waiting" | "expired" | "error">("idle");
  const [qrError, setQrError] = useState("");
  const pollTimer = useRef<number | undefined>(undefined);
  const expireTimer = useRef<number | undefined>(undefined);
  const qrGeneration = useRef(0);

  // SMS login
  const [phone, setPhone] = useState("+86 ");
  const [sms, setSms] = useState<{ verificationId: string; captchaToken: string } | null>(null);
  const [code, setCode] = useState("");
  const [smsSending, setSmsSending] = useState(false);
  const [smsVerifying, setSmsVerifying] = useState(false);
  const [smsHint, setSmsHint] = useState("");

  const stopQrPolling = () => {
    qrGeneration.current += 1;
    if (pollTimer.current) window.clearTimeout(pollTimer.current);
    if (expireTimer.current) window.clearTimeout(expireTimer.current);
    pollTimer.current = undefined;
    expireTimer.current = undefined;
  };

  useEffect(() => () => stopQrPolling(), []);

  useEffect(() => {
    if (mode === "qr") return;
    stopQrPolling();
    setQrStatus("idle");
    setQrError("");
  }, [mode]);

  const startQr = async () => {
    stopQrPolling();
    const gen = qrGeneration.current;
    setQrStatus("loading");
    setQrError("");
    try {
      const r = await api<QrStartResp>("/api/guangya/login/qr/start", { method: "POST" });
      if (gen !== qrGeneration.current) return;
      setQr(r);
      setQrStatus("waiting");
      const intervalMs = Math.max(2, r.interval || 5) * 1000;
      const pollOnce = async () => {
        if (gen !== qrGeneration.current) return;
        try {
          const p = await api<{ status: string; message?: string; session?: GuangyaView }>(
            "/api/guangya/login/qr/poll",
            { method: "POST", body: { deviceCode: r.deviceCode } },
          );
          if (gen !== qrGeneration.current) return;
          if (p.status === "success") {
            stopQrPolling();
            setQrStatus("idle");
            setQr(null);
            toast.success("光鸭云盘扫码登录成功");
            if (p.session) onChanged(p.session);
            else {
              try {
                const g = await api<GuangyaView>("/api/guangya/status");
                onChanged(g);
              } catch {
                // 忽略状态刷新失败，SSE/下次刷新会同步
              }
            }
          } else if (p.status === "expired" || p.status === "denied") {
            stopQrPolling();
            setQrStatus(p.status === "expired" ? "expired" : "error");
            setQrError(p.status === "expired" ? "二维码已过期，请刷新" : "已在手机上拒绝授权");
          } else if (p.status === "error") {
            stopQrPolling();
            setQrStatus("error");
            setQrError(p.message || "扫码登录异常");
          } else {
            pollTimer.current = window.setTimeout(pollOnce, intervalMs);
          }
        } catch (e: any) {
          if (gen !== qrGeneration.current) return;
          stopQrPolling();
          setQrStatus("error");
          setQrError(e.message || "轮询扫码状态失败");
        }
      };
      pollTimer.current = window.setTimeout(pollOnce, intervalMs);
      expireTimer.current = window.setTimeout(() => {
        if (gen !== qrGeneration.current) return;
        stopQrPolling();
        setQrStatus((s) => (s === "waiting" ? "expired" : s));
      }, Math.max(60, r.expiresIn || 300) * 1000);
    } catch (e: any) {
      if (gen !== qrGeneration.current) return;
      setQrStatus("error");
      setQrError(e.message || "获取登录二维码失败");
    }
  };

  const smsStart = async () => {
    if (!phone.trim() || phone.trim().length < 5) {
      toast.error("请输入包含国际区号的手机号，例如 +86 13800138000");
      return;
    }
    setSmsSending(true);
    try {
      const r = await api<{ verificationId: string; captchaToken: string }>("/api/guangya/login/sms/start", {
        method: "POST",
        body: { phone: phone.trim() },
      });
      setSms(r);
      setSmsHint("验证码已发送，请查收短信并填写");
      toast.success("短信验证码已发送");
    } catch (e: any) {
      toast.error(e.message || "发送验证码失败");
    } finally {
      setSmsSending(false);
    }
  };

  const smsComplete = async () => {
    if (!sms) return;
    if (!code.trim()) {
      toast.error("请输入短信验证码");
      return;
    }
    setSmsVerifying(true);
    try {
      const g = await api<GuangyaView>("/api/guangya/login/sms/complete", {
        method: "POST",
        body: { phone: phone.trim(), code: code.trim(), verificationId: sms.verificationId, captchaToken: sms.captchaToken },
      });
      toast.success("光鸭云盘登录成功");
      onChanged(g);
      setSms(null);
      setCode("");
      setSmsHint("");
    } catch (e: any) {
      toast.error(e.message || "登录失败");
    } finally {
      setSmsVerifying(false);
    }
  };

  const logout = async () => {
    try {
      const g = await api<GuangyaView>("/api/guangya/logout", { method: "POST" });
      onChanged(g);
      toast.success("已退出光鸭云盘登录");
    } catch (e: any) {
      toast.error(e.message || "退出失败");
    }
  };

  const qrValue = qr?.verificationUriComplete || qr?.verificationUri || qr?.userCode || "";

  return (
    <div className="space-y-6">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <Cloud className="h-5 w-5 text-indigo-500" /> 光鸭云盘账号
          </CardTitle>
        </CardHeader>
        <CardContent>
          {guangya.loggedIn ? (
            <div className="flex flex-col gap-4 rounded-2xl border border-emerald-200/70 bg-emerald-50/60 p-5 sm:flex-row sm:items-center">
              <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-gradient-to-br from-emerald-400 to-teal-500 text-white shadow-lg">
                <CheckCircle2 className="h-6 w-6" />
              </div>
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2 text-base font-semibold text-slate-900">
                  已登录
                  <Badge variant="success">在线</Badge>
                </div>
                <div className="mt-1 text-sm text-slate-600">
                  账号：{guangya.nickname || guangya.user?.sub || guangya.user?.nickname || "光鸭云盘用户"}
                </div>
                <div className="mt-0.5 text-xs text-slate-500">
                  登录时间：{formatTime(guangya.loggedInAt ? new Date(guangya.loggedInAt * 1000).toISOString() : null)}
                  {" · "}
                  令牌到期：{formatTime(guangya.expiresAt ? new Date(guangya.expiresAt * 1000).toISOString() : null)}
                </div>
              </div>
              <Button variant="outline" onClick={logout}>
                <LogOut /> 退出登录
              </Button>
            </div>
          ) : (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center gap-3">
                <button
                  onClick={() => setMode("qr")}
                  className={`flex items-center gap-2 rounded-2xl px-4 py-2 text-sm font-medium transition ${
                    mode === "qr" ? "bg-white text-slate-900 shadow-sm" : "text-slate-500 hover:bg-white/60"
                  }`}
                >
                  <QrCode className="h-4 w-4" /> 扫码登录
                </button>
                <button
                  onClick={() => setMode("sms")}
                  className={`flex items-center gap-2 rounded-2xl px-4 py-2 text-sm font-medium transition ${
                    mode === "sms" ? "bg-white text-slate-900 shadow-sm" : "text-slate-500 hover:bg-white/60"
                  }`}
                >
                  <MessageSquareText className="h-4 w-4" /> 短信验证码登录
                </button>
              </div>

              {mode === "qr" ? (
                <div className="flex flex-col items-center gap-4 rounded-3xl border border-white/60 bg-white/45 p-4 sm:flex-row sm:items-start sm:p-6">
                  <div className="flex aspect-square w-full max-w-[208px] shrink-0 items-center justify-center rounded-3xl bg-white p-3 shadow-md">
                    {qr && qrStatus === "waiting" && qrValue ? (
                      <QRCodeSVG value={qrValue} size={180} className="h-auto w-full max-w-[180px]" />
                    ) : qrStatus === "loading" ? (
                      <Loader2 className="h-8 w-8 animate-spin text-indigo-500" />
                    ) : (
                      <div className="px-3 text-center text-xs leading-relaxed text-slate-400">
                        {qrStatus === "expired" ? "二维码已过期" : qrStatus === "error" ? qrError : "未获取"}
                      </div>
                    )}
                  </div>
                  <div className="min-w-0 flex-1 space-y-3">
                    {qr && qrStatus === "waiting" && (
                      <div className="rounded-2xl bg-white/60 px-4 py-2.5 text-sm">
                        <span className="text-slate-500">授权码：</span>
                        <span className="font-mono text-base font-semibold tracking-wider text-slate-900">{qr.userCode}</span>
                        <div className="mt-1 text-xs text-slate-500">等待扫码…</div>
                      </div>
                    )}
                    <div className="flex flex-wrap gap-2">
                      <Button variant="gradient" onClick={startQr} disabled={qrStatus === "loading" || qrStatus === "waiting"}>
                        {qrStatus === "loading" ? <Loader2 className="animate-spin" /> : <RefreshCw />}
                        {qr ? "刷新二维码" : "获取二维码"}
                      </Button>
                      {qrStatus === "error" && qrError && <span className="self-center text-xs text-rose-600">{qrError}</span>}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="max-w-xl space-y-4 rounded-3xl border border-white/60 bg-white/45 p-6">
                  <div className="space-y-2">
                    <Label htmlFor="gy-phone">手机号（含国际区号）</Label>
                    <Input
                      id="gy-phone"
                      value={phone}
                      onChange={(e) => setPhone(e.target.value)}
                      placeholder="+86 13800138000"
                      disabled={!!sms}
                    />
                  </div>
                  {!sms ? (
                    <Button variant="gradient" onClick={smsStart} disabled={smsSending}>
                      {smsSending ? <Loader2 className="animate-spin" /> : <MessageSquareText />}
                      发送验证码
                    </Button>
                  ) : (
                    <>
                      <div className="space-y-2">
                        <Label htmlFor="gy-code">短信验证码</Label>
                        <Input
                          id="gy-code"
                          value={code}
                          onChange={(e) => setCode(e.target.value)}
                          placeholder="6 位验证码"
                          inputMode="numeric"
                        />
                        {smsHint && <div className="text-xs text-slate-500">{smsHint}</div>}
                      </div>
                      <div className="flex gap-2">
                        <Button variant="gradient" onClick={smsComplete} disabled={smsVerifying}>
                          {smsVerifying ? <Loader2 className="animate-spin" /> : <CheckCircle2 />}
                          完成登录
                        </Button>
                        <Button
                          variant="ghost"
                          onClick={() => {
                            setSms(null);
                            setCode("");
                            setSmsHint("");
                          }}
                        >
                          重新发送
                        </Button>
                      </div>
                    </>
                  )}
                </div>
              )}
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
