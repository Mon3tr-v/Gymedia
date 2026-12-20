import { useEffect, useState } from "react";
import { Loader2, Trash2, TriangleAlert } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

export function DeleteConfirmDialog({
  open,
  onOpenChange,
  title,
  targetName,
  description,
  deleteFilesLabel,
  onConfirm,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  targetName: string;
  description: string;
  deleteFilesLabel: string;
  onConfirm: (deleteFiles: boolean) => Promise<void>;
}) {
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setDeleteFiles(false);
      setBusy(false);
    }
  }, [open]);

  const confirm = async () => {
    setBusy(true);
    try {
      await onConfirm(deleteFiles);
      onOpenChange(false);
    } catch (e: any) {
      toast.error(e?.message || "删除失败");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <TriangleAlert className="h-5 w-5 text-rose-500" /> {title}
          </DialogTitle>
          <DialogDescription className="break-all">{targetName}</DialogDescription>
        </DialogHeader>
        <div className="space-y-3">
          <p className="text-sm leading-relaxed text-slate-600">{description}</p>
          <label className="flex cursor-pointer items-start gap-2.5 rounded-2xl border border-rose-100 bg-rose-50/60 p-3">
            <input
              type="checkbox"
              checked={deleteFiles}
              onChange={(e) => setDeleteFiles(e.target.checked)}
              disabled={busy}
              className="mt-0.5 h-4 w-4 accent-rose-600"
            />
            <span className="min-w-0">
              <span className="block text-sm font-medium text-rose-700">{deleteFilesLabel}</span>
              <span className="mt-0.5 block text-xs leading-relaxed text-slate-500">
                删除后不可恢复。
              </span>
            </span>
          </label>
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)} disabled={busy}>
            取消
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={busy}>
            {busy ? <Loader2 className="animate-spin" /> : <Trash2 />} 确认删除
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
