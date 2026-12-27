import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

export function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  let v = bytes;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

export function formatTime(iso?: string | null): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(
    d.getMinutes(),
  )}`;
}

export function formatRelative(iso?: string | null): string {
  if (!iso) return "—";
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return iso;
  const diff = Date.now() - t;
  const m = Math.floor(diff / 60000);
  if (m < 1) return "刚刚";
  if (m < 60) return `${m} 分钟前`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} 小时前`;
  const d = Math.floor(h / 24);
  if (d < 30) return `${d} 天前`;
  return formatTime(iso);
}

export const KIND_LABEL: Record<string, string> = {
  movie: "电影",
  collection: "系列电影",
  tv: "剧集",
};

/** 作品在流转目录下的英文类型顶层目录，与后端 kind_root_dir 保持一致。 */
export function kindRootDir(kind?: string | null): string {
  switch (kind) {
    case "tv":
      return "TV Shows";
    case "movie":
      return "Movies";
    case "collection":
      return "Collections";
    default:
      return "";
  }
}

export function workCloudPath(kind?: string | null, category?: string | null, folderName?: string | null): string {
  const parts = [kindRootDir(kind), (category || "").trim(), (folderName || "").trim()].filter(Boolean);
  return parts.join("/");
}

export const STATUS_LABEL: Record<string, string> = {
  staged: "中转站",
  incomplete: "不完整",
  library: "媒体库",
};
