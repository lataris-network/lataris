// A sentence with parts that are not text: `rich("app.settings_saved_in", { path: <Path …/> })` fills each
// {name} with a node (a path, a command, a link) and turns <b>…</b> into <strong>. The whole sentence is one
// catalogue text, so a language puts the parts where its own word order wants them.
import { Fragment, type ReactNode } from "react";
import { t, type TextKey } from "./t";

export function rich(key: TextKey, nodes: Readonly<Record<string, ReactNode>> = {}, vars: Readonly<Record<string, unknown>> = {}): ReactNode {
  const text = t(key, vars);
  const out: ReactNode[] = [];
  const re = /<b>(.*?)<\/b>|\{(\w+)\}/gs;
  let at = 0;
  let n = 0;
  for (const m of text.matchAll(re)) {
    const from = m.index ?? 0;
    if (from > at) out.push(text.slice(at, from));
    if (m[1] !== undefined) out.push(<strong key={n++}>{m[1]}</strong>);
    else out.push(<Fragment key={n++}>{nodes[m[2] ?? ""] ?? m[0]}</Fragment>);
    at = from + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}
