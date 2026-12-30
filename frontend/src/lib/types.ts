export interface DirRef {
  id: string;
  name: string;
  path: string;
}

export interface Directories {
  root: DirRef | null;
  inbox: DirRef | null;
  staging: DirRef | null;
  incomplete: DirRef | null;
  failed: DirRef | null;
  library: DirRef | null;
}

export interface NamingSettings {
  movieFolder: string;
  movieFile: string;
  collectionFolder: string;
  collectionMovieFolder: string;
  tvFolder: string;
  seasonFolder: string;
  episodeFile: string;
}

export interface ScanSettings {
  skipDirs: string[];
  minMatchScore: number;
  ffprobePath: string;
  probeTimeoutSecs: number;
  refreshHours: number;
}

export interface TmdbView {
  hasApiKey: boolean;
  apiKeyMasked: string;
  language: string;
  region: string;
  proxy: {
    enabled: boolean;
    scheme: string;
    host: string;
    port: number;
    username: string;
    hasPassword: boolean;
    password: string;
  };
}

export interface GuangyaUser {
  sub?: string;
  nickname?: string;
  name?: string;
  [key: string]: unknown;
}

export interface GuangyaView {
  loggedIn: boolean;
  user: GuangyaUser | null;
  expiresAt: number | null;
  loggedInAt?: number | null;
  nickname?: string;
  deviceId?: string;
}

export interface ClassificationRule {
  name: string;
  genreIds: string;
  originalLanguage: string;
  productionCountries: string;
  originCountry: string;
  keywords: string;
}

export interface ClassificationSettings {
  movie: ClassificationRule[];
  tv: ClassificationRule[];
}

export interface StrmSource {
  id: string;
  name: string;
  path: string;
}

export interface StrmView {
  dataDir: string;
  strmRoot: string;
  baseUrl: string;
  sources: StrmSource[];
  syncSubtitles: boolean;
  syncFonts: boolean;
  syncAudio: boolean;
  syncExtras: boolean;
  embedAssFonts: boolean;
  localFontDir: string;
  autoSyncLibrary: boolean;
  embyUrl: string;
  embyDataDir: string;
  hasEmbyApiKey: boolean;
  embyApiKeyMasked: string;
  embyProxyPort: number;
}

export interface StrmSyncStats {
  sources: number;
  videos: number;
  subtitles: number;
  fonts: number;
  audio: number;
  extras: number;
  written: number;
  skipped: number;
  removed: number;
  embeddedSubtitles: number;
  embeddedFonts: number;
  errorCount: number;
  errors: string[];
}

export interface StrmSyncStatus {
  running: boolean;
  last: null | {
    ok: boolean;
    finishedAt?: string;
    message?: string;
    stats?: StrmSyncStats;
  };
}

export interface SettingsData {
  directories: Directories;
  naming: NamingSettings;
  scan: ScanSettings;
  classification: ClassificationSettings;
  strm: StrmView;
  tmdb: TmdbView;
  guangya: GuangyaView;
}

export interface WorkStats {
  total: number;
  required: number;
  present: number;
  missing: number;
  ignored: number;
  unreleased: number;
  complete: boolean;
}

export interface Work {
  id: number;
  kind: string;
  tmdbId: number;
  title: string;
  originalTitle?: string | null;
  year?: number | null;
  posterPath?: string | null;
  overview?: string | null;
  folderName: string;
  folderId?: string | null;
  category: string;
  status: string;
  needsAttention: boolean;
  attentionNote?: string | null;
  createdAt: string;
  updatedAt: string;
  stats?: WorkStats;
  missingPreview?: string[];
}

export interface WorkItem {
  id: number;
  workId: number;
  kind: string;
  tmdbId?: number | null;
  seasonNumber?: number | null;
  episodeNumber?: number | null;
  title: string;
  airDate?: string | null;
  released: boolean;
  ignored: boolean;
  present: boolean;
  mediaFileId?: number | null;
}

export interface WorkDetail extends Work {
  stats: WorkStats;
  items: WorkItem[];
  files?: MediaFile[];
}

export interface TaskRow {
  id: number;
  kind: string;
  status: string;
  total: number;
  processed: number;
  succeeded: number;
  failed: number;
  message?: string | null;
  startedAt: string;
  finishedAt?: string | null;
}

export interface Candidate {
  tmdbType?: string;
  tmdbId: number;
  title: string;
  originalTitle?: string;
  year?: number | null;
  overview?: string | null;
  posterPath?: string | null;
  score?: number | null;
}

export interface ParsedName {
  title?: string;
  year?: number | null;
  season?: number | null;
  episode?: number | null;
}

export interface MediaFile {
  id: number;
  cloudFileId: string;
  name: string;
  originalName?: string | null;
  ext?: string | null;
  size: number;
  cloudPath?: string | null;
  status: string;
  failureCode?: string | null;
  failureReason?: string | null;
  parsed?: ParsedName | null;
  probe?: Record<string, unknown> | null;
  candidates?: Candidate[] | null;
  tmdbType?: string | null;
  tmdbId?: number | null;
  seasonNumber?: number | null;
  episodeNumber?: number | null;
  renamedName?: string | null;
  targetDir?: string | null;
  updatedAt: string;
}

export interface AlertRow {
  id: number;
  kind: string;
  workId?: number | null;
  title: string;
  message: string;
  read: boolean;
  createdAt: string;
}

export interface ActivityLog {
  id: number;
  level: string;
  category: string;
  message: string;
  meta?: Record<string, unknown>;
  createdAt: string;
}

export type JobStatus = "running" | "success" | "failed" | "partial";

export interface Job {
  id: string;
  kind: string;
  title: string;
  status: JobStatus;
  total: number;
  processed: number;
  succeeded: number;
  failed: number;
  current: string;
  message: string;
  createdAt: string;
  startedAt: string;
  finishedAt: string;
  result?: Record<string, any> | null;
  meta?: Record<string, any> | null;
}
