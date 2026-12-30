const TOKEN_KEY = "gymedia_token";
const DEFAULT_TIMEOUT_MS = 30000;

export function getToken(): string {
  return localStorage.getItem(TOKEN_KEY) || "";
}

export function setToken(token: string) {
  if (token) localStorage.setItem(TOKEN_KEY, token);
  else localStorage.removeItem(TOKEN_KEY);
}

export class ApiError extends Error {
  status: number;
  code?: string;
  constructor(message: string, status: number, code?: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

function statusFallbackMessage(status: number): string {
  if (status === 401) return "未登录或登录已失效，请重新登录";
  if (status === 403) return "没有权限执行此操作";
  if (status === 404) return "请求的资源不存在";
  if (status === 409) return "当前状态冲突，请刷新后重试";
  if (status === 413) return "文件过大，超过上传大小限制";
  if (status === 429) return "请求过于频繁，请稍后再试";
  if (status === 502 || status === 503 || status === 504) return "后端服务暂时不可用，请稍后重试";
  return `请求失败（HTTP ${status}）`;
}

function handleUnauthorized(status: number, path: string) {
  if (status === 401 && !path.startsWith("/api/auth/")) {
    window.dispatchEvent(new CustomEvent("gymedia:unauthorized"));
  }
}

function parseErrorBody(text: string): any {
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return null;
  }
}

function authHeaders(extra?: Record<string, string>, auth = true): Record<string, string> {
  const headers: Record<string, string> = { ...(extra || {}) };
  const token = getToken();
  if (token && auth) headers.Authorization = `Bearer ${token}`;
  return headers;
}

interface ApiOptions {
  method?: string;
  body?: unknown;
  auth?: boolean;
  timeoutMs?: number;
  signal?: AbortSignal;
  headers?: Record<string, string>;
}

export async function api<T = any>(path: string, opts: ApiOptions = {}): Promise<T> {
  const headers = authHeaders(opts.headers, opts.auth !== false);
  if (opts.body !== undefined) headers["Content-Type"] = "application/json";

  const controller = new AbortController();
  const timeoutMs = opts.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  let timedOut = false;
  const timer =
    timeoutMs > 0
      ? window.setTimeout(() => {
          timedOut = true;
          controller.abort();
        }, timeoutMs)
      : undefined;
  const onExternalAbort = () => controller.abort();
  if (opts.signal) {
    if (opts.signal.aborted) controller.abort();
    else opts.signal.addEventListener("abort", onExternalAbort, { once: true });
  }

  let res: Response;
  let text: string;
  try {
    res = await fetch(path, {
      method: opts.method || "GET",
      headers,
      body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined,
      signal: controller.signal,
    });
    // 超时同样覆盖响应体读取阶段
    text = await res.text();
  } catch {
    if (timedOut) throw new ApiError("请求超时，请稍后重试", 0);
    if (opts.signal?.aborted) throw new ApiError("请求已取消", 0);
    throw new ApiError("无法连接后端服务，请检查服务是否启动", 0);
  } finally {
    if (timer !== undefined) window.clearTimeout(timer);
    if (opts.signal) opts.signal.removeEventListener("abort", onExternalAbort);
  }

  const data = parseErrorBody(text);
  if (!res.ok) {
    const msg = data?.error?.message || statusFallbackMessage(res.status);
    handleUnauthorized(res.status, path);
    throw new ApiError(msg, res.status, data?.error?.code);
  }
  return data as T;
}

interface ApiRawOptions {
  method?: string;
  headers?: Record<string, string>;
  auth?: boolean;
  signal?: AbortSignal;
  /** 覆盖建立连接/等待响应头阶段的超时；默认不限制（如长时间 SSE/流式响应）。 */
  timeoutMs?: number;
}

/** Raw authenticated fetch for non-JSON responses. Timeout covers connection + response headers only. */
export async function apiRaw(path: string, opts: ApiRawOptions = {}): Promise<Response> {
  const headers = authHeaders(opts.headers, opts.auth !== false);
  const controller = new AbortController();
  const timeoutMs = opts.timeoutMs ?? 0;
  let timedOut = false;
  const timer =
    timeoutMs > 0
      ? window.setTimeout(() => {
          timedOut = true;
          controller.abort();
        }, timeoutMs)
      : undefined;
  const onExternalAbort = () => controller.abort();
  if (opts.signal) {
    if (opts.signal.aborted) controller.abort();
    else opts.signal.addEventListener("abort", onExternalAbort, { once: true });
  }
  try {
    let res: Response;
    try {
      res = await fetch(path, { method: opts.method || "GET", headers, signal: controller.signal });
    } catch {
      if (timedOut) throw new ApiError("请求超时，请稍后重试", 0);
      if (opts.signal?.aborted) throw new ApiError("请求已取消", 0);
      throw new ApiError("无法连接后端服务，请检查服务是否启动", 0);
    }
    if (!res.ok) {
      let msg = statusFallbackMessage(res.status);
      try {
        const text = await res.text();
        const data = parseErrorBody(text);
        if (data?.error?.message) msg = data.error.message;
      } catch {
        // ignore body read failure
      }
      handleUnauthorized(res.status, path);
      throw new ApiError(msg, res.status);
    }
    return res;
  } finally {
    if (timer !== undefined) window.clearTimeout(timer);
    if (opts.signal) opts.signal.removeEventListener("abort", onExternalAbort);
  }
}

export interface ApiBlobResult {
  blob: Blob;
  headers: Headers;
  status: number;
}

/** Authenticated download that keeps timeout protection active while the whole body is read. */
export async function apiBlob(
  path: string,
  opts: { timeoutMs?: number; signal?: AbortSignal } = {},
): Promise<ApiBlobResult> {
  const controller = new AbortController();
  const timeoutMs = opts.timeoutMs ?? 120000;
  let timedOut = false;
  const timer =
    timeoutMs > 0
      ? window.setTimeout(() => {
          timedOut = true;
          controller.abort();
        }, timeoutMs)
      : undefined;
  const onExternalAbort = () => controller.abort();
  if (opts.signal) {
    if (opts.signal.aborted) controller.abort();
    else opts.signal.addEventListener("abort", onExternalAbort, { once: true });
  }
  try {
    let res: Response;
    try {
      res = await fetch(path, { headers: authHeaders(), signal: controller.signal });
    } catch {
      if (timedOut) throw new ApiError("请求超时，请稍后重试", 0);
      if (opts.signal?.aborted) throw new ApiError("请求已取消", 0);
      throw new ApiError("无法连接后端服务，请检查服务是否启动", 0);
    }
    if (!res.ok) {
      let msg = statusFallbackMessage(res.status);
      try {
        const text = await res.text();
        const data = parseErrorBody(text);
        if (data?.error?.message) msg = data.error.message;
      } catch {
        // ignore
      }
      handleUnauthorized(res.status, path);
      throw new ApiError(msg, res.status);
    }
    const blob = await res.blob();
    return { blob, headers: res.headers, status: res.status };
  } catch (e) {
    if (e instanceof ApiError) throw e;
    if (timedOut) throw new ApiError("下载超时，请稍后重试", 0);
    if (opts.signal?.aborted) throw new ApiError("请求已取消", 0);
    throw new ApiError("下载失败：无法连接后端服务", 0);
  } finally {
    if (timer !== undefined) window.clearTimeout(timer);
    if (opts.signal) opts.signal.removeEventListener("abort", onExternalAbort);
  }
}

/** Upload a File/Blob with progress reporting, timeout and cancellation (XHR is required for upload progress). */
export function uploadJsonFile<T = any>(
  path: string,
  file: Blob,
  opts: { onProgress?: (percent: number) => void; signal?: AbortSignal; timeoutMs?: number } = {},
): Promise<T> {
  return new Promise((resolve, reject) => {
    if (opts.signal?.aborted) {
      reject(new ApiError("已取消上传", 0));
      return;
    }
    const xhr = new XMLHttpRequest();
    xhr.open("POST", path, true);
    const timeoutMs = opts.timeoutMs ?? 30 * 60 * 1000;
    xhr.timeout = timeoutMs > 0 ? timeoutMs : 0;
    const token = getToken();
    if (token) xhr.setRequestHeader("Authorization", `Bearer ${token}`);
    xhr.setRequestHeader("Content-Type", "application/json");

    const onAbort = () => xhr.abort();
    const cleanup = () => opts.signal?.removeEventListener("abort", onAbort);
    opts.signal?.addEventListener("abort", onAbort, { once: true });

    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable && opts.onProgress) {
        opts.onProgress(Math.min(100, Math.round((e.loaded / e.total) * 100)));
      }
    };
    xhr.onload = () => {
      cleanup();
      const data = parseErrorBody(xhr.responseText);
      if (xhr.status >= 200 && xhr.status < 300) {
        opts.onProgress?.(100);
        resolve(data as T);
        return;
      }
      handleUnauthorized(xhr.status, path);
      reject(
        new ApiError(
          data?.error?.message || statusFallbackMessage(xhr.status),
          xhr.status,
          data?.error?.code,
        ),
      );
    };
    xhr.onerror = () => {
      cleanup();
      reject(new ApiError("上传失败：无法连接后端服务", 0));
    };
    xhr.ontimeout = () => {
      cleanup();
      reject(new ApiError("上传超时，请重试", 0));
    };
    xhr.onabort = () => {
      cleanup();
      reject(new ApiError("已取消上传", 0));
    };
    xhr.send(file);
  });
}

export function imageUrl(path?: string | null, size = "w342"): string {
  if (!path) return "";
  return `/api/public/image?size=${encodeURIComponent(size)}&path=${encodeURIComponent(path)}`;
}
