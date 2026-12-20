import { Loader2 } from "lucide-react";
import { cn } from "@/lib/utils";

/** 全站统一加载态：居中旋转图标 + 「加载中…」 */
export function Loading({ className, label = "加载中…" }: { className?: string; label?: string }) {
  return (
    <div className={cn("flex w-full items-center justify-center gap-2 py-16 text-slate-500", className)}>
      <Loader2 className="h-5 w-5 animate-spin text-indigo-500" />
      <span className="text-sm">{label}</span>
    </div>
  );
}
