// What a field carries when it takes secret text: the web wallet's pages (the browser wallet, the Android app's
// screens), the browser extension's pages and the desktop app's panels all use these, so a field cannot be given less
// by one place than by another. They are spread onto the element: `<input {...secretInput} type="password" />`.
//
// Why. A phone's keyboard treats a text field as ordinary text: it may correct what is typed, offer it back as a
// suggestion and learn it (word history, next-word data, a sync of its own). Chromium turns `autocomplete="off"` into
// "no suggestions" for the keyboard, but adds "auto-correct" unless `autocorrect="off"` is said too, so every
// attribute here is needed. A recovery word is an ordinary dictionary word, which is what makes this matter.

/** The keyboard's help, off: no correcting, no capital letters of its own, no spelling marks. */
export const noKeyboardHelp = {
  autoCapitalize: "none",
  autoCorrect: "off",
  spellCheck: false,
} as const;

/**
 * Secret text: a recovery word, the recovery passphrase, a pasted login link. No browser, password manager or keyboard
 * stores, fills or corrects it: the keyboard's help is off, `autocomplete` is off, and the managers' own opt-outs
 * (1Password's and LastPass's) are set.
 *
 * A field of several words (the 24 recovery words) stays a `textarea`, or a text `input`, and is not made
 * `type="password"`: a password field hides what is typed, so a mistake in 24 words cannot be seen and fixed, and it
 * is one line only, where the words are written (and pasted) as a list.
 */
export const secretInput = {
  ...noKeyboardHelp,
  autoComplete: "off",
  "data-1p-ignore": true,
  "data-lpignore": true,
} as const;

/**
 * A wallet's password: the keyboard's help is off, and `autocomplete` is the one the field's job names
 * (`current-password` to unlock or confirm, `new-password` to set one), so that a password manager the person chose may
 * still offer to fill or save it. The wallet's recovery words and passphrase are `secretInput`, never this.
 */
export function passwordInput(autoComplete: "current-password" | "new-password") {
  return { ...noKeyboardHelp, autoComplete } as const;
}
