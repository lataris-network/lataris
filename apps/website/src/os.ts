// The visitor's system, read from what the browser says about itself. A phone is told apart first, because
// an Android phone calls itself Linux and an iPad can call itself a Mac.
import { useEffect, useState } from "react";
import type { Os } from "./release";

/** A system the page marks as the visitor's; "phone" is a phone or tablet; null is a system it has no app
 * for, or none the browser names. */
export type Detected = Os | "phone" | null;

/** The parts of `navigator` that name the system. */
export interface Agent {
  userAgent: string;
  /** `navigator.userAgentData.platform`, else `navigator.platform`. */
  platform: string;
  /** `navigator.userAgentData.mobile`, when the browser says it. */
  mobile?: boolean;
  maxTouchPoints?: number;
}

export function detectOs(a: Agent): Detected {
  const ua = a.userAgent;
  const platform = a.platform;
  if (a.mobile === true || /Android|iPhone|iPad|iPod|Mobi/i.test(ua)) return "phone";
  // An iPad asks for the desktop site and says Mac: only a Mac with a touch screen gives it away.
  if (/Mac/i.test(platform) && (a.maxTouchPoints ?? 0) > 1) return "phone";
  if (/CrOS/i.test(ua)) return null;
  if (/Win/i.test(platform) || /Windows/i.test(ua)) return "windows";
  if (/Mac/i.test(platform) || /Macintosh/i.test(ua)) return "mac";
  if (/Linux|X11/i.test(platform) || /Linux|X11/i.test(ua)) return "linux";
  return null;
}

/** The current browser's agent, or null where there is no browser (the unit tests, a server). */
export function browserAgent(): Agent | null {
  if (typeof navigator === "undefined") return null;
  const data = (navigator as Navigator & { userAgentData?: { platform?: string; mobile?: boolean } }).userAgentData;
  return {
    userAgent: navigator.userAgent,
    platform: data?.platform || navigator.platform || "",
    ...(data?.mobile === undefined ? {} : { mobile: data.mobile }),
    maxTouchPoints: navigator.maxTouchPoints,
  };
}

/** The visitor's system, once the page is in the browser. Until then (and in a static rendering) it is
 * undefined, so the page is the same for everyone and then marks one system. */
export function useVisitorOs(): Detected | undefined {
  const [os, setOs] = useState<Detected | undefined>(undefined);
  useEffect(() => {
    const a = browserAgent();
    setOs(a ? detectOs(a) : null);
  }, []);
  return os;
}
