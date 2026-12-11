// Pieces of a page that carry the language: a sentence with links inside it, a time, difficulty as work.
import { NBSP, superscript, workExponent } from "@ltr/ui-kit";
import { Fragment, type ReactNode } from "react";
import type { Texts } from "./text";

/** A sentence from the catalogue with nodes in its `{slots}`: `rich(x, "key", { hash: <Link/> })`. A slot the text
 * does not have is left out; a slot with no node stays as written. */
export function rich(x: Texts, key: string, slots: Record<string, ReactNode>, vars: Record<string, unknown> = {}): ReactNode {
  const marks = Object.fromEntries(Object.keys(slots).map((k) => [k, `{${k}}`]));
  const parts = x.slots(x.t(key, { ...marks, ...vars }));
  return parts.map((p, i) => {
    const m = /^\{(\w+)\}$/.exec(p);
    const node = m ? slots[m[1] as string] : undefined;
    return node === undefined ? p : <Fragment key={i}>{node}</Fragment>;
  });
}

/** A time: relative under 24 hours, then the date, with the exact UTC time on hover and for assistive technology. */
export function TimeText({ x, unix }: { x: Texts; unix: number }) {
  const exact = `${new Date(unix * 1000).toISOString().slice(0, 19).replace("T", " ")} UTC`;
  const parts = x.when(unix).split(/(\d+)/);
  return (
    <time dateTime={new Date(unix * 1000).toISOString()} title={exact}>
      {parts.map((p, i) =>
        i % 2 === 1 ? (
          <span className="tn" key={i}>
            {p}
          </span>
        ) : (
          p
        ),
      )}
    </time>
  );
}

/** Difficulty as work a person can read: "≈ 2²⁴·¹ hashes per block"; screen readers hear the power in words. */
export function WorkText({ x, hashes }: { x: Texts; hashes: number | bigint | string }) {
  const e = workExponent(hashes);
  return (
    <span className="work">
      <span aria-hidden="true">{`≈${NBSP}2${superscript(e)} ${x.t("work.per_block")}`}</span>
      <span className="visually-hidden">{x.t("work.spoken", { power: x.dec(String(e)) })}</span>
    </span>
  );
}
