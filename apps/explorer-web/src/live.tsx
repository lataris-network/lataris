// Live updates: one EventSource on /api/events refreshes whatever is on screen.

import { useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useContext, useEffect, useState } from "react";
import { liveRetryDelayMs } from "./connection";
import { useTexts } from "./i18n/use";

interface Live {
  connected: boolean;
  /** Height of the newest block announced while this page has been open. */
  lastBlock: number | null;
}

const LiveContext = createContext<Live>({ connected: false, lastBlock: null });

export function useLive(): Live {
  return useContext(LiveContext);
}

function parse(e: MessageEvent<string>): Record<string, unknown> {
  try {
    const v: unknown = JSON.parse(e.data);
    return typeof v === "object" && v !== null ? (v as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

export function LiveProvider({ children }: { children: ReactNode }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const { t } = useTexts();
  const [live, setLive] = useState<Live>({ connected: false, lastBlock: null });

  useEffect(() => {
    // EventSource reconnects by itself after a dropped connection; the status reflects it. Back after a
    // drop (the connection or the explorer was away), the pages fetch again what they missed, or never
    // received. An answer it cannot reconnect from (429: this visitor already holds its live streams, or a
    // 5xx) closes it for good, so then a new one is opened after a growing pause (liveRetryDelayMs).
    let source: EventSource | null = null;
    let retry: ReturnType<typeof setTimeout> | undefined;
    let attempt = 0;
    let dropped = false;
    const open = () => {
      const s = new EventSource("/api/events");
      source = s;
      s.onopen = () => {
        attempt = 0;
        setLive((l) => ({ ...l, connected: true }));
        if (dropped) {
          dropped = false;
          void client.invalidateQueries();
        }
      };
      s.onerror = () => {
        dropped = true;
        setLive((l) => ({ ...l, connected: false }));
        if (s.readyState === EventSource.CLOSED && retry === undefined) {
          retry = setTimeout(() => {
            retry = undefined;
            open();
          }, liveRetryDelayMs(attempt));
          attempt += 1;
        }
      };
      s.addEventListener("block", (e) => {
        const height = Number(parse(e).height);
        setLive((l) => ({ ...l, lastBlock: height }));
        announce(t("announce.block", { height }));
        void client.invalidateQueries();
      });
      s.addEventListener("reorg", (e) => {
        announce(t("announce.reorg", { height: Number(parse(e).height) }));
        void client.invalidateQueries();
      });
      s.addEventListener("lagged", () => void client.invalidateQueries());
      s.addEventListener("mempool", () => {
        for (const key of ["summary", "mempool", "tx", "address"]) {
          void client.invalidateQueries({ queryKey: [key] });
        }
      });
    };
    open();
    return () => {
      if (retry !== undefined) clearTimeout(retry);
      source?.close();
    };
  }, [client, announce, t]);

  return <LiveContext.Provider value={live}>{children}</LiveContext.Provider>;
}
