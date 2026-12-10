// Signing in: the login link's token is exchanged for a session once, then removed from the
// address bar so it never lands in history or a bookmark.

import { useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useState } from "react";
import { ApiError, getSession, setSignedOutHandler, signIn, signOut, tokenFrom } from "./api";
import { t } from "./i18n/t";

export type SessionState =
  | { status: "checking" }
  | { status: "signed-out"; message?: string }
  | { status: "ready"; network: string };

interface SessionApi {
  state: SessionState;
  signIn: (linkOrToken: string) => Promise<void>;
  signOut: () => Promise<void>;
}

const Ctx = createContext<SessionApi | null>(null);

export function useSession(): SessionApi {
  const v = useContext(Ctx);
  if (!v) throw new Error("useSession outside SessionProvider");
  return v;
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function SessionProvider({ children }: { children: ReactNode }) {
  const client = useQueryClient();
  const [state, setState] = useState<SessionState>({ status: "checking" });

  useEffect(() => {
    setSignedOutHandler(() => {
      client.clear();
      // Keep the reason already shown (an explicit sign-out) over a late 401 of a poll.
      setState((prev) =>
        prev.status === "signed-out"
          ? prev
          : { status: "signed-out", message: t("session.your_session_ended_sign_in_again") },
      );
    });
    let cancelled = false;
    // A login link opened in this tab (on load, or pasted into the address bar later, which
    // changes only the fragment).
    const start = (first: boolean) => {
      const token = tokenFrom(window.location.hash);
      if (!token && !first) return;
      if (token) window.history.replaceState(null, "", window.location.pathname + window.location.search);
      void (async () => {
        try {
          const s = token ? await signIn(token) : await getSession();
          if (cancelled) return;
          client.clear();
          setState(s ? { status: "ready", network: s.network } : { status: "signed-out" });
        } catch (e) {
          if (!cancelled) setState({ status: "signed-out", message: message(e) });
        }
      })();
    };
    start(true);
    const onHash = () => start(false);
    window.addEventListener("hashchange", onHash);
    return () => {
      cancelled = true;
      window.removeEventListener("hashchange", onHash);
    };
  }, [client]);

  const doSignIn = useCallback(async (text: string) => {
    const token = tokenFrom(text);
    if (!token) throw new ApiError(400, t("session.that_is_not_a_sign_in"));
    const s = await signIn(token);
    setState({ status: "ready", network: s.network });
  }, []);

  const doSignOut = useCallback(async () => {
    try {
      await signOut();
    } finally {
      client.clear();
      setState({ status: "signed-out", message: t("session.you_are_signed_out") });
    }
  }, [client]);

  return <Ctx.Provider value={{ state, signIn: doSignIn, signOut: doSignOut }}>{children}</Ctx.Provider>;
}
