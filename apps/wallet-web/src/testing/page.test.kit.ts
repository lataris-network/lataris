// A page's buttons and fields in a test, without a browser: a component is rendered to markup, the handlers its elements
// were given are called as a click or typing would call them, and it is rendered again with the state they left. A test
// file mocks "react" with `stateful` and the JSX runtimes with `recording`. Effects do not run, as in any rendering to
// markup.
import type { ReactElement, ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

type React = typeof import("react");
interface Props {
  id?: string;
  type?: string;
  htmlFor?: string;
  disabled?: boolean;
  checked?: boolean;
  value?: string;
  children?: ReactNode;
  onChange?: (e: unknown) => void;
  onBlur?: (e: unknown) => void;
  onClick?: (e: unknown) => void;
  onSubmit?: (e: unknown) => void;
}
type Element = ReactElement<Props>;

/** The state of the page's components, by the place and the order each has there: what `useId` names. */
const kept = new Map<string, unknown>();
/** The host elements (`button`, `input`, ...) made in the last rendering. */
let drawn: Element[] = [];

/** React with a `useState` whose state outlives a rendering to markup. */
export function stateful(react: React): React {
  const useState = (first?: unknown) => {
    const id = react.useId();
    if (!kept.has(id)) kept.set(id, typeof first === "function" ? (first as () => unknown)() : first);
    const set = (next: unknown) => {
      kept.set(id, typeof next === "function" ? (next as (was: unknown) => unknown)(kept.get(id)) : next);
    };
    return [kept.get(id), set];
  };
  return { ...react, useState: useState as React["useState"] };
}

/** A JSX runtime that remembers the host elements it makes. */
export function recording<T extends object>(runtime: T): T {
  const out = { ...runtime } as Record<string, unknown>;
  for (const name of ["jsx", "jsxs", "jsxDEV"]) {
    const make = out[name];
    if (typeof make !== "function") continue;
    out[name] = (type: unknown, ...rest: unknown[]) => {
      const element = make(type, ...rest) as Element;
      if (typeof type === "string") drawn.push(element);
      return element;
    };
  }
  return out as T;
}

const isElement = (node: unknown): node is Element => typeof node === "object" && node !== null && "props" in node;

/** The elements written inside `node`, itself included: those another component makes are not. */
function within(node: ReactNode): Element[] {
  if (Array.isArray(node)) return node.flatMap(within);
  return isElement(node) ? [node, ...within(node.props.children)] : [];
}

/** The words written inside `node`. */
function words(node: ReactNode): string {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(words).join("");
  return isElement(node) ? words(node.props.children) : "";
}

/** The words of some markup, as they are read. */
export function readable(html: string): string {
  return html
    .replace(/<[^>]+>/g, " ")
    .replace(/&#x27;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, "&")
    .replace(/\s+/g, " ");
}

/** A rendered component, used as a person uses it. */
export class Page {
  #node: ReactElement;
  #html = "";

  constructor(node: ReactElement) {
    kept.clear();
    this.#node = node;
    this.show(node);
  }

  /** Render `node`, or the same again, with the state kept so far. */
  show(node: ReactElement = this.#node): void {
    this.#node = node;
    drawn = [];
    this.#html = renderToStaticMarkup(node);
  }

  get text(): string {
    return readable(this.#html);
  }

  /** The field under `label`, or undefined. */
  field(label: string): Props | undefined {
    const id = drawn.find((e) => e.type === "label" && e.props.htmlFor !== undefined && words(e).trim() === label.trim())?.props.htmlFor;
    return drawn.find((e) => e.type !== "label" && id !== undefined && e.props.id === id)?.props;
  }

  /** The box that `label` stands beside, or undefined. */
  box(label: string): Props | undefined {
    const beside = drawn.find((e) => e.type === "label" && words(e).trim() === label.trim());
    return within(beside).find((e) => e.type === "input" && e.props.type === "checkbox")?.props;
  }

  /** The button that says `label`: the one that sends a form (`submit`), or one of its own. */
  button(label: string, submit = false): Props | undefined {
    return this.#button(label, submit)?.props;
  }

  #button(label: string, submit: boolean): Element | undefined {
    return drawn.find((e) => e.type === "button" && (e.props.type === "submit") === submit && words(e).trim() === label.trim());
  }

  /** Type `value` into the field under `label`, and leave the field. */
  async type(label: string, value: string): Promise<void> {
    const change = this.field(label)?.onChange;
    if (change === undefined) throw new Error(`no field "${label}" to type into`);
    change({ target: { value } });
    await this.#settle();
    this.field(label)?.onBlur?.({});
    await this.#settle();
  }

  /** Tick the box beside `label`. */
  async tick(label: string): Promise<void> {
    const change = this.box(label)?.onChange;
    if (change === undefined) throw new Error(`no box "${label}" to tick`);
    change({ target: { checked: true } });
    await this.#settle();
  }

  /** Press the button that says `label`. */
  async press(label: string): Promise<void> {
    const button = this.button(label);
    if (button?.onClick === undefined || button.disabled) throw new Error(`no button "${label}" to press`);
    button.onClick({});
    await this.#settle();
  }

  /** Send the form whose button says `label`. */
  async submit(label: string): Promise<void> {
    const button = this.#button(label, true);
    const form = drawn.find((e) => e.type === "form" && button !== undefined && within(e).includes(button));
    if (form?.props.onSubmit === undefined || button?.props.disabled) throw new Error(`no form to send with "${label}"`);
    form.props.onSubmit({ preventDefault: () => {} });
    await this.#settle();
  }

  /** What the handlers began comes to its end, and is shown. */
  async #settle(): Promise<void> {
    for (let i = 0; i < 20; i += 1) await new Promise((done) => setTimeout(done));
    this.show();
  }
}
