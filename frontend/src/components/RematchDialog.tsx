import { useEffect, useRef, useState } from "react";
import { Film, Loader2, Search, Tv, Wand2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { useJobs } from "@/lib/jobs";
import { cn } from "@/lib/utils";
import type { Candidate, Job, MediaFile } from "@/lib/types";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Poster } from "@/components/Poster";
import { Loading } from "@/components/Loading";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

/**
 * 手动重匹配弹窗：支持按片名/文件名关键词搜索 TMDB 候选（电影 / 剧集两套搜索），
 * 也可以直接填写 TMDB ID。电影只需 TMDB ID；剧集还需季号与集号（S00 特别篇季号填 0）。
 */
export function RematchDialog({
  media,
  initialCandidate,
  open,
  onOpenChange,
  onDone,
}: {
  media: MediaFile | null;
  initialCandidate?: Candidate | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onDone: () => void;
}) {
  const [tmdbType, setTmdbType] = useState<"movie" | "tv">("movie");
  const [tmdbId, setTmdbId] = useState("");
  const [season, setSeason] = useState("");
  const [episode, setEpisode] = useState("");
  const [keyword, setKeyword] = useState("");
  const [searching, setSearching] = useState(false);
  const [searched, setSearched] = useState(false);
  const [results, setResults] = useState<Candidate[]>([]);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const searchSeq = useRef(0);
  const { trackJob } = useJobs();

  useEffect(() => {
    searchSeq.current += 1;
    if (!open || !media) {
      setSearching(false);
      return;
    }
    const candidate = initialCandidate || null;
    const candidateType = candidate
      ? candidate.tmdbType === "tv"
        ? "tv"
        : "movie"
      : null;
    setTmdbType(candidateType ?? (media.tmdbType === "tv" ? "tv" : "movie"));
    setTmdbId(candidate ? String(candidate.tmdbId) : media.tmdbId ? String(media.tmdbId) : "");
    setSeason(
      media.seasonNumber != null
        ? String(media.seasonNumber)
        : media.parsed?.season != null
          ? String(media.parsed.season)
          : "",
    );
    setEpisode(
      media.episodeNumber != null
        ? String(media.episodeNumber)
        : media.parsed?.episode != null
          ? String(media.parsed.episode)
          : "",
    );
    setKeyword(candidate?.title || media.parsed?.title || "");
    if (candidate && candidateType) {
      setResults([candidate]);
      setSearched(true);
      setSelectedKey(`${candidateType}-${candidate.tmdbId}`);
    } else {
      setResults([]);
      setSearched(false);
      setSelectedKey(null);
    }
    setSearching(false);
    setBusy(false);
  }, [open, media, initialCandidate]);

  if (!media) return null;

  const switchType = (t: "movie" | "tv") => {
    if (t === tmdbType) return;
    searchSeq.current += 1;
    setSearching(false);
    setTmdbType(t);
    setResults([]);
    setSearched(false);
    setSelectedKey(null);
  };

  const search = async () => {
    const q = keyword.trim();
    if (!q) {
      toast.error("请输入片名或文件名关键词");
      return;
    }
    const seq = ++searchSeq.current;
    setSearching(true);
    setSelectedKey(null);
    try {
      const year = typeof media.parsed?.year === "number" ? `&year=${media.parsed.year}` : "";
      const r = await api<{ results: Candidate[] }>(
        `/api/tmdb/search?type=${tmdbType}&query=${encodeURIComponent(q)}${year}`,
      );
      if (seq !== searchSeq.current) return;
      setResults(r.results || []);
      setSearched(true);
    } catch (e: any) {
      if (seq !== searchSeq.current) return;
      toast.error(e.message || "TMDB 搜索失败");
      setResults([]);
      setSearched(true);
    } finally {
      if (seq === searchSeq.current) setSearching(false);
    }
  };

  const pick = (c: Candidate) => {
    const key = `${c.tmdbType}-${c.tmdbId}`;
    setSelectedKey(key);
    setTmdbId(String(c.tmdbId));
  };

  const submit = async () => {
    const idNum = Number(tmdbId);
    if (!tmdbId.trim() || !Number.isInteger(idNum) || idNum <= 0) {
      toast.error("请先搜索并选择一个候选，或直接输入有效的 TMDB ID");
      return;
    }
    let s: number | null = null;
    let e: number | null = null;
    if (tmdbType === "tv") {
      if (!/^\d+$/.test(season.trim()) || !/^\d+$/.test(episode.trim())) {
        toast.error("剧集重匹配必须填写集号和季号（特别篇季号填 0，例如 S00E01 → 季 0、集 1）");
        return;
      }
      s = Number(season);
      e = Number(episode);
    }
    setBusy(true);
    try {
      const r = await api<{ job: Job }>(`/api/media/${media.id}/rematch`, {
        method: "POST",
        body: { tmdbType, tmdbId: idNum, season: s, episode: e },
      });
      trackJob(r.job);
      onDone();
    } catch (err: any) {
      toast.error(err.message || "提交重新匹配失败");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>重匹配 TMDB</DialogTitle>
          <DialogDescription className="break-all">
            原始文件：{media.originalName || media.name}
            <br />
            当前文件：{media.renamedName || media.name}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4">
          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              onClick={() => switchType("movie")}
              className={cn(
                "flex items-center justify-center gap-2 rounded-2xl border px-4 py-2.5 text-sm font-medium transition",
                tmdbType === "movie"
                  ? "border-indigo-300 bg-white text-slate-900 shadow-sm"
                  : "border-white/60 bg-white/40 text-slate-500 hover:bg-white/70",
              )}
            >
              <Film className="h-4 w-4" /> 电影
            </button>
            <button
              type="button"
              onClick={() => switchType("tv")}
              className={cn(
                "flex items-center justify-center gap-2 rounded-2xl border px-4 py-2.5 text-sm font-medium transition",
                tmdbType === "tv"
                  ? "border-indigo-300 bg-white text-slate-900 shadow-sm"
                  : "border-white/60 bg-white/40 text-slate-500 hover:bg-white/70",
              )}
            >
              <Tv className="h-4 w-4" /> 剧集
            </button>
          </div>

          {/* TMDB 搜索：输入片名 / 文件名关键词，点击候选项即可填入 TMDB ID */}
          <div className="space-y-2">
            <Label>搜索 TMDB {tmdbType === "tv" ? "剧集" : "电影"}</Label>
            <div className="flex gap-2">
              <div className="relative min-w-0 flex-1">
                <Search className="pointer-events-none absolute left-3 top-1/2 z-10 h-4 w-4 -translate-y-1/2 text-slate-600" />
                <Input
                  className="pl-9"
                  value={keyword}
                  onChange={(e) => setKeyword(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      search();
                    }
                  }}
                  placeholder="片名 / 文件名关键词"
                />
              </div>
              <Button variant="outline" onClick={search} disabled={searching || !keyword.trim()}>
                {searching ? <Loader2 className="animate-spin" /> : <Search />}
                搜索
              </Button>
            </div>
            {(searching || searched) && (
              <div className="max-h-64 overflow-y-auto rounded-2xl border border-white/60 bg-white/40 p-1.5">
                {searching ? (
                  <Loading className="h-24" />
                ) : results.length > 0 ? (
                  <div className="grid grid-cols-1 gap-1.5">
                    {results.map((c) => {
                      const key = `${c.tmdbType}-${c.tmdbId}`;
                      const active = selectedKey === key;
                      return (
                        <button
                          type="button"
                          key={key}
                          onClick={() => pick(c)}
                          className={cn(
                            "flex w-full items-start gap-3 rounded-xl border px-2.5 py-2 text-left transition",
                            active
                              ? "border-indigo-300 bg-indigo-50/80 shadow-sm"
                              : "border-transparent bg-white/50 hover:bg-white/90",
                          )}
                        >
                          <Poster
                            path={c.posterPath}
                            alt={c.title}
                            className="h-[66px] w-11 shrink-0 rounded-lg"
                            size="w92"
                          />
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                              <span className="text-sm font-semibold text-slate-900">{c.title}</span>
                              {c.year ? <span className="text-xs text-slate-500">({c.year})</span> : null}
                              <span className="rounded-md bg-white/80 px-1.5 py-0.5 text-[10px] font-medium text-slate-500">
                                {tmdbType === "tv" ? "剧集" : "电影"} #{c.tmdbId}
                              </span>
                            </div>
                            {c.originalTitle && c.originalTitle !== c.title && (
                              <div className="text-[11px] text-slate-500">{c.originalTitle}</div>
                            )}
                            {c.overview && (
                              <div className="mt-0.5 line-clamp-2 text-[11px] leading-relaxed text-slate-500">
                                {c.overview}
                              </div>
                            )}
                          </div>
                          {active && (
                            <span className="mt-1 shrink-0 rounded-full bg-indigo-500 px-2 py-0.5 text-[10px] font-medium text-white">
                              已选
                            </span>
                          )}
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <div className="flex h-24 items-center justify-center text-sm text-slate-500">没有找到候选</div>
                )}
              </div>
            )}
          </div>

          <div className="space-y-2">
            <Label>TMDB ID</Label>
            <Input
              value={tmdbId}
              onChange={(e) => {
                setTmdbId(e.target.value);
                setSelectedKey(null);
              }}
              placeholder={tmdbType === "tv" ? "42589" : "1726"}
              inputMode="numeric"
            />
          </div>

          {tmdbType === "tv" && (
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-2">
                <Label>季号（特别篇填 0）</Label>
                <Input
                  value={season}
                  onChange={(e) => setSeason(e.target.value)}
                  placeholder="1"
                  inputMode="numeric"
                />
              </div>
              <div className="space-y-2">
                <Label>集号</Label>
                <Input
                  value={episode}
                  onChange={(e) => setEpisode(e.target.value)}
                  placeholder="1"
                  inputMode="numeric"
                />
              </div>
            </div>
          )}
        </div>

        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)} disabled={busy}>
            取消
          </Button>
          <Button variant="gradient" onClick={submit} disabled={busy}>
            {busy ? <Loader2 className="animate-spin" /> : <Wand2 />}
            重新处理
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
