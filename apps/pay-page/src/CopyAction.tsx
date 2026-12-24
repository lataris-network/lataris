import { useEffect, useState } from "react";

/** A button that copies `text` and says so, on screen for 2 s and to screen readers (`onSaid`). Its label
 * says what it copies. */
export function CopyAction({ text, label, done, failed, onSaid }: { text: string; label: string; done: string; failed: string; onSaid: (message: string) => void }) {
  const [note, setNote] = useState<string | null>(null);
  useEffect(() => {
    if (note === null) return;
    const timer = window.setTimeout(() => setNote(null), 2000);
    return () => window.clearTimeout(timer);
  }, [note]);
  const copy = async () => {
    let said = done;
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      said = failed;
    }
    setNote(said);
    onSaid(said);
  };
  return (
    <span className="pay-copy">
      <button type="button" className="button button-secondary" onClick={() => void copy()}>
        {label}
      </button>
      {note !== null && (
        <span className="pay-copy-note" aria-hidden="true">
          {note}
        </span>
      )}
    </span>
  );
}
