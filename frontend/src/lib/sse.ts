import { useEffect, useRef } from "react";
import { getToken } from "./api";

export interface AppEvent {
  type: string;
  payload: any;
  ts: number;
}

/** Subscribe to the backend SSE stream (auto-reconnects). */
export function useAppEvents(handler: (ev: AppEvent) => void) {
  const ref = useRef(handler);
  ref.current = handler;

  useEffect(() => {
    const token = getToken();
    if (!token) return;
    let closed = false;
    let es: EventSource | null = null;
    let retryTimer: number | undefined;

    const connect = () => {
      if (closed) return;
      es = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
      es.onmessage = (e) => {
        if (!e.data || e.data === "keepalive") return;
        try {
          const ev = JSON.parse(e.data) as AppEvent;
          ref.current(ev);
        } catch {
          // ignore malformed events
        }
      };
      es.onerror = () => {
        es?.close();
        if (!closed) retryTimer = window.setTimeout(connect, 3000);
      };
    };
    connect();

    return () => {
      closed = true;
      if (retryTimer) window.clearTimeout(retryTimer);
      es?.close();
    };
  }, []);
}
