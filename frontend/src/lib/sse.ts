import { useEffect, useRef } from "react";
import { getToken } from "./api";

export interface AppEvent {
  type: string;
  payload: any;
  ts: number;
}

type Handler = (ev: AppEvent) => void;

const subscribers = new Set<Handler>();
let source: EventSource | null = null;
let reconnectTimer: number | undefined;
let retryDelay = 3000;
let openedBefore = false;
let authCheckInFlight = false;
const MAX_RETRY_DELAY = 30000;

function dispatch(ev: AppEvent) {
  for (const handler of Array.from(subscribers)) {
    try {
      handler(ev);
    } catch {
      // ignore subscriber errors so one bad handler does not break others
    }
  }
}

function clearReconnectTimer() {
  if (reconnectTimer !== undefined) {
    window.clearTimeout(reconnectTimer);
    reconnectTimer = undefined;
  }
}

function closeSource() {
  if (source) {
    source.onopen = null;
    source.onmessage = null;
    source.onerror = null;
    source.close();
    source = null;
  }
  clearReconnectTimer();
}

function scheduleReconnect() {
  if (reconnectTimer !== undefined || subscribers.size === 0 || !getToken()) return;
  const delay = retryDelay;
  retryDelay = Math.min(MAX_RETRY_DELAY, retryDelay * 2);
  reconnectTimer = window.setTimeout(() => {
    reconnectTimer = undefined;
    connect();
  }, delay);
}

function connect() {
  if (source || subscribers.size === 0 || typeof window === "undefined") return;
  const token = getToken();
  if (!token) return;
  const es = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
  source = es;
  es.onopen = () => {
    if (source !== es) return;
    retryDelay = 3000;
    if (openedBefore) {
      // 断线重连后补发一次 resync，让各页面重新拉取断线期间可能丢失的状态
      dispatch({ type: "resync", payload: { reconnect: true }, ts: Date.now() });
    }
    openedBefore = true;
  };
  es.onmessage = (e) => {
    if (source !== es) return;
    if (!e.data || e.data === "keepalive") return;
    try {
      const ev = JSON.parse(e.data) as AppEvent;
      dispatch(ev);
    } catch {
      // ignore malformed events
    }
  };
  es.onerror = () => {
    if (source !== es) return;
    es.onopen = null;
    es.onmessage = null;
    es.onerror = null;
    es.close();
    source = null;
    if (subscribers.size === 0) return;
    // EventSource 无法读取 HTTP 状态码：用一次轻量鉴权请求检查 token 是否已失效/被注销。
    if (authCheckInFlight) {
      scheduleReconnect();
      return;
    }
    authCheckInFlight = true;
    const currentToken = getToken();
    const controller = new AbortController();
    const authTimer = window.setTimeout(() => controller.abort(), 10000);
    fetch("/api/auth/me", {
      headers: currentToken ? { Authorization: `Bearer ${currentToken}` } : {},
      signal: controller.signal,
    })
      .then((res) => {
        if (res.status === 401) {
          window.dispatchEvent(new CustomEvent("gymedia:unauthorized"));
          return;
        }
        scheduleReconnect();
      })
      .catch(() => {
        scheduleReconnect();
      })
      .finally(() => {
        window.clearTimeout(authTimer);
        authCheckInFlight = false;
      });
  };
}

function subscribe(handler: Handler): () => void {
  subscribers.add(handler);
  if (subscribers.size === 1) {
    openedBefore = false;
    retryDelay = 3000;
    connect();
  }
  return () => {
    subscribers.delete(handler);
    if (subscribers.size === 0) {
      closeSource();
      openedBefore = false;
      retryDelay = 3000;
    }
  };
}

/** Subscribe to the shared backend SSE stream (one EventSource for the whole app, auto-reconnects). */
export function useAppEvents(handler: Handler) {
  const ref = useRef(handler);
  ref.current = handler;

  useEffect(() => subscribe((ev) => ref.current(ev)), []);
}
