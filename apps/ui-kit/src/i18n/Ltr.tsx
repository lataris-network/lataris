import type { ReactNode } from "react";

/**
 * Text that always reads left to right inside a right-to-left sentence: an address, a hash, an amount, a
 * payment link, a number with its unit. A `<bdi dir="ltr">` isolates it, so the neighbouring Arabic neither
 * reorders its characters nor moves its punctuation. Harmless in left-to-right text.
 */
export function Ltr({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <bdi dir="ltr" className={className ? `ltr-isolate ${className}` : "ltr-isolate"}>
      {children}
    </bdi>
  );
}
