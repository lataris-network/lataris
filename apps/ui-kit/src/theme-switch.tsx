// The picker for the light/dark choice (theme.ts). The words come from the app's catalogue.

import { useId, useState } from "react";
import { getTheme, setTheme, type Theme, THEMES } from "./theme";

/** Three radio choices: follow the system, light, dark. Applies and keeps the choice as it is made. */
export function ThemeSwitch({
  legend,
  hint,
  names,
  onChange,
}: {
  legend: string;
  hint?: string;
  /** The text of each choice. */
  names: Readonly<Record<Theme, string>>;
  onChange?: (theme: Theme) => void;
}) {
  const id = useId();
  const [theme, choose] = useState<Theme>(getTheme);
  return (
    <fieldset aria-describedby={hint ? `${id}-hint` : undefined}>
      <legend>{legend}</legend>
      {hint && (
        <p className="hint" id={`${id}-hint`}>
          {hint}
        </p>
      )}
      <div className="choices theme-choices">
        {THEMES.map((t) => (
          <label className="choice" key={t}>
            <input
              type="radio"
              name={`${id}-theme`}
              value={t}
              checked={theme === t}
              onChange={() => {
                setTheme(t);
                choose(t);
                onChange?.(t);
              }}
            />
            <span>{names[t]}</span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}
