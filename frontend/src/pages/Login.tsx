import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { Clapperboard, Loader2, LogIn } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useAuth, type AdminUser } from "@/lib/auth";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

export default function Login() {
  const { login } = useAuth();
  const navigate = useNavigate();
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const r = await api<{ token: string; user: AdminUser }>("/api/auth/login", {
        method: "POST",
        body: { username, password },
        auth: false,
      });
      login(r.token, r.user);
      toast.success("登录成功");
      navigate("/");
    } catch (err: any) {
      toast.error(err.message || "登录失败");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-screen items-center justify-center p-6">
      <div className="w-full max-w-md animate-fade-up">
        <div className="mb-6 flex flex-col items-center text-center">
          <div className="flex h-16 w-16 items-center justify-center rounded-[22px] bg-gradient-to-br from-blue-500 via-indigo-500 to-violet-500 text-white shadow-xl shadow-indigo-500/30">
            <Clapperboard className="h-8 w-8" />
          </div>
          <h1 className="mt-4 text-3xl font-semibold tracking-tight">
            <span className="text-gradient">Gymedia</span>
          </h1>
        </div>

        <Card className="glass-strong">
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <LogIn className="h-5 w-5 text-indigo-500" /> 管理员登录
            </CardTitle>
          </CardHeader>
          <CardContent>
            <form onSubmit={submit} className="space-y-4">
              <div className="space-y-2">
                <Label htmlFor="username">用户名</Label>
                <Input
                  id="username"
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  autoComplete="username"
                  required
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor="password">密码</Label>
                <Input
                  id="password"
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  autoComplete="current-password"
                  autoFocus
                  required
                />
              </div>
              <Button type="submit" variant="gradient" className="w-full" size="lg" disabled={busy}>
                {busy && <Loader2 className="animate-spin" />}
                登录
              </Button>
            </form>
          </CardContent>
        </Card>
      </div>
    </div>
  );
}
