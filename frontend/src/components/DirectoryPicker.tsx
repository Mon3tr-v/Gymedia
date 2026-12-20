import { useEffect, useState } from "react";
import { ChevronLeft, Folder, FolderPlus, HardDrive, Loader2, Check } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";
import type { DirRef } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Loading } from "@/components/Loading";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

interface DirItem {
  id: string;
  name: string;
  parentId: string;
}

interface Crumb {
  id: string;
  name: string;
}

export function DirectoryPicker({
  open,
  onOpenChange,
  title,
  description,
  initialDir,
  onSelect,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description?: string;
  initialDir?: DirRef | null;
  onSelect: (dir: DirRef) => void;
}) {
  const [stack, setStack] = useState<Crumb[]>([{ id: "", name: "云盘" }]);
  const [dirs, setDirs] = useState<DirItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState("");
  const [error, setError] = useState("");

  const current = stack[stack.length - 1];

  useEffect(() => {
    if (!open) return;
    setError("");
    setNewName("");
    if (initialDir?.id) {
      setStack([
        { id: "", name: "云盘" },
        { id: initialDir.id, name: initialDir.name },
      ]);
    } else {
      setStack([{ id: "", name: "云盘" }]);
    }
  }, [open, initialDir]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoading(true);
    setError("");
    api<{ dirs: DirItem[] }>(`/api/cloud/dirs?parentId=${encodeURIComponent(current.id)}`)
      .then((r) => {
        if (!cancelled) setDirs(r.dirs || []);
      })
      .catch((e) => {
        if (!cancelled) {
          setDirs([]);
          setError(e.message || "读取目录失败");
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, current.id]);

  const enter = (d: DirItem) => setStack((s) => [...s, { id: d.id, name: d.name }]);
  const goUp = () => setStack((s) => (s.length > 1 ? s.slice(0, -1) : s));

  const createFolder = async () => {
    const name = newName.trim();
    if (!name) return;
    setCreating(true);
    try {
      await api("/api/cloud/mkdir", { method: "POST", body: { parentId: current.id, name } });
      toast.success(`已新建文件夹「${name}」`);
      setNewName("");
      const r = await api<{ dirs: DirItem[] }>(`/api/cloud/dirs?parentId=${encodeURIComponent(current.id)}`);
      setDirs(r.dirs || []);
    } catch (e: any) {
      toast.error(e.message || "新建文件夹失败");
    } finally {
      setCreating(false);
    }
  };

  const choose = () => {
    if (!current.id) {
      toast.info("请先进入一个文件夹后再选择");
      return;
    }
    const path =
      stack.length <= 1 ? "/" : "/" + stack.slice(1).map((c) => c.name).join("/");
    onSelect({ id: current.id, name: current.name, path });
    onOpenChange(false);
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>

        <div className="flex flex-wrap items-center gap-1 rounded-2xl bg-white/50 px-3 py-2 text-sm">
          <HardDrive className="mr-1 h-4 w-4 text-indigo-500" />
          {stack.map((c, i) => (
            <span key={`${c.id}-${i}`} className="flex items-center">
              {i > 0 && <span className="mx-1 text-slate-300">/</span>}
              <button
                className={cn(
                  "rounded-lg px-1.5 py-0.5 transition hover:bg-white",
                  i === stack.length - 1 ? "font-semibold text-slate-900" : "text-slate-500",
                )}
                onClick={() => setStack((s) => s.slice(0, i + 1))}
              >
                {c.name}
              </button>
            </span>
          ))}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" size="sm" onClick={goUp} disabled={stack.length <= 1}>
            <ChevronLeft /> 上一级
          </Button>
          <div className="flex min-w-0 flex-1 items-center gap-2 sm:ml-auto sm:max-w-xs">
            <Input
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              placeholder="新建文件夹名称"
              className="h-9 min-w-0 flex-1"
              onKeyDown={(e) => {
                if (e.key === "Enter") createFolder();
              }}
            />
            <Button
              variant="outline"
              size="sm"
              onClick={createFolder}
              disabled={creating || !newName.trim()}
            >
              {creating ? <Loader2 className="animate-spin" /> : <FolderPlus />}
              新建
            </Button>
          </div>
        </div>

        <div className="min-h-[220px] max-h-[300px] overflow-y-auto rounded-2xl border border-white/60 bg-white/40 p-2">
          {loading ? (
            <Loading className="h-40" />
          ) : error ? (
            <div className="flex h-40 items-center justify-center px-6 text-center text-sm text-rose-600">
              {error}
            </div>
          ) : dirs.length === 0 ? (
            <div className="flex h-40 flex-col items-center justify-center gap-1 text-sm text-slate-400">
              <Folder className="h-7 w-7 opacity-50" />
              暂无文件夹
            </div>
          ) : (
            <div className="grid gap-1 sm:grid-cols-2">
              {dirs.map((d) => (
                <button
                  key={d.id}
                  onDoubleClick={() => enter(d)}
                  onClick={() => enter(d)}
                  className="flex items-center gap-2 rounded-xl px-3 py-2.5 text-left text-sm text-slate-700 transition hover:bg-white/90"
                >
                  <Folder className="h-4 w-4 shrink-0 fill-amber-300/80 text-amber-500" />
                  <span className="truncate">{d.name}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            取消
          </Button>
          <Button variant="gradient" onClick={choose} disabled={!current.id}>
            <Check /> 选择当前目录
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
