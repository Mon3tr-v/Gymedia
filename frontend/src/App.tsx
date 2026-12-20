import { useCallback, useEffect, useState } from "react";
import { Navigate, Route, Routes } from "react-router-dom";
import { api, setToken } from "@/lib/api";
import { AuthContext, type AdminUser } from "@/lib/auth";
import { AppShell } from "@/components/AppShell";
import { Loading } from "@/components/Loading";
import Setup from "@/pages/Setup";
import Login from "@/pages/Login";
import Dashboard from "@/pages/Dashboard";
import Scan from "@/pages/Scan";
import Staging from "@/pages/Staging";
import Incomplete from "@/pages/Incomplete";
import Failed from "@/pages/Failed";
import Library from "@/pages/Library";
import Miaochuan from "@/pages/Miaochuan";
import SettingsPage from "@/pages/Settings";

export default function App() {
  const [loading, setLoading] = useState(true);
  const [needsSetup, setNeedsSetup] = useState(false);
  const [user, setUser] = useState<AdminUser | null>(null);
  const [offline, setOffline] = useState("");

  const bootstrap = useCallback(async () => {
    setLoading(true);
    setOffline("");
    try {
      const s = await api<{ needsSetup: boolean; authenticated: boolean }>("/api/auth/status");
      setNeedsSetup(s.needsSetup);
      if (s.authenticated) {
        try {
          setUser(await api<AdminUser>("/api/auth/me"));
        } catch {
          setUser(null);
        }
      } else {
        setUser(null);
      }
    } catch (e: any) {
      setOffline(e?.message || "无法连接后端服务");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    bootstrap();
  }, [bootstrap]);

  useEffect(() => {
    const onUnauthorized = () => {
      setToken("");
      setUser(null);
    };
    window.addEventListener("gymedia:unauthorized", onUnauthorized);
    return () => window.removeEventListener("gymedia:unauthorized", onUnauthorized);
  }, []);

  const login = useCallback((token: string, u: AdminUser) => {
    setToken(token);
    setUser(u);
    setNeedsSetup(false);
  }, []);

  const logout = useCallback(() => {
    setToken("");
    setUser(null);
  }, []);

  if (loading) {
    return <Loading className="min-h-screen" />;
  }

  if (offline) {
    return (
      <div className="flex min-h-screen items-center justify-center p-6">
        <div className="glass-strong max-w-md p-8 text-center">
          <div className="text-lg font-semibold text-slate-900">无法连接后端服务</div>
          <p className="mt-2 text-sm text-slate-500">{offline}</p>
          <button
            onClick={bootstrap}
            className="mt-5 rounded-2xl bg-slate-900 px-5 py-2 text-sm text-white transition hover:bg-slate-800"
          >
            重试
          </button>
        </div>
      </div>
    );
  }

  return (
    <AuthContext.Provider value={{ user, login, logout }}>
      <Routes>
        {needsSetup ? (
          <>
            <Route path="/setup" element={<Setup />} />
            <Route path="*" element={<Navigate to="/setup" replace />} />
          </>
        ) : !user ? (
          <>
            <Route path="/login" element={<Login />} />
            <Route path="*" element={<Navigate to="/login" replace />} />
          </>
        ) : (
          <Route element={<AppShell />}>
            <Route path="/" element={<Dashboard />} />
            <Route path="/scan" element={<Scan />} />
            <Route path="/staging" element={<Staging />} />
            <Route path="/incomplete" element={<Incomplete />} />
            <Route path="/failed" element={<Failed />} />
            <Route path="/library" element={<Library />} />
            <Route path="/miaochuan" element={<Miaochuan />} />
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="*" element={<Navigate to="/" replace />} />
          </Route>
        )}
      </Routes>
    </AuthContext.Provider>
  );
}
