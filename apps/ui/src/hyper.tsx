// A merchant's order page (hypereffect, resolved by the worker), drawn with
// plain elements in a frame of its own. Everything in it is the merchant's:
// nothing may look like the wallet's own payment screen, so its buttons never
// take the wallet's main style. Images from elsewhere stay out, as loading
// one tells that server who looks. Without a `host` the page is shown, not
// operated.

import { useEffect, useState } from "preact/hooks";
import { shownImage, signalAt } from "./cassis-logic";
import type { HyperNode } from "./types";

export interface HyperHost {
  /** Write `value` at the signal `path` the control binds. */
  write(path: string, value: unknown): void;
  /** Run the handler `event` (`onPress`, `onChange`, ...) of element `id`. */
  trigger(id: string, event: string): void;
}

const str = (value: unknown): string => (typeof value === "string" ? value : "");
const num = (value: unknown, fallback: number): number => (typeof value === "number" ? value : fallback);
const visible = (node: HyperNode) => node.attrs.visible !== false;
const tone = (variant: string) => (["info", "success", "warning", "failure", "neutral"].includes(variant) ? variant : "info");

/** A text control that keeps what is typed and writes it through. */
function TextInput(props: { node: HyperNode; shown: unknown; host?: HyperHost; disabled: boolean }) {
  const { node, host } = props;
  const { attrs } = node;
  const path = str(attrs.bind);
  const variant = str(attrs.variant);
  const shown = props.shown === null || props.shown === undefined ? "" : String(props.shown);
  const [text, setText] = useState(shown);
  // The merchant may write the path: its value is shown.
  useEffect(() => setText(shown), [shown]);
  const write = (raw: string) => {
    setText(raw);
    if (!path || !host) return;
    if (variant === "number") {
      const number = Number(raw.replace(",", "."));
      host.write(path, raw.trim() === "" || !Number.isFinite(number) ? null : number);
    } else {
      host.write(path, raw);
    }
  };
  const error = str(attrs.error);
  const common = {
    id: `hyper-${node.id}`,
    value: text,
    disabled: props.disabled,
    placeholder: str(attrs.placeholder),
    "aria-invalid": error ? true : undefined,
    onInput: (e: Event) => write((e.currentTarget as HTMLInputElement).value),
    onBlur: () => attrs.onChange && host?.trigger(node.id, "onChange"),
  };
  return (
    <label class="hyper-field" for={common.id}>
      {attrs.label ? <span class="hyper-label">{str(attrs.label)}</span> : null}
      {variant === "multiline" ? (
        <textarea rows={3} {...common} />
      ) : (
        <input
          {...common}
          type={(variant === "password" ? "password" : variant === "email" ? "email" : "text") as "text"}
          inputMode={variant === "number" ? "decimal" : undefined}
          onKeyDown={(e) => e.key === "Enter" && attrs.onSubmit && host?.trigger(node.id, "onSubmit")}
        />
      )}
      {error ? <span class="hyper-error">{error}</span> : null}
    </label>
  );
}

export function Hyper(props: { tree: HyperNode[]; signals: Record<string, unknown> | null; host?: HyperHost }) {
  const { host, signals } = props;
  const [tabs, setTabs] = useState<Record<string, string>>({});
  const value = (path: string) => (path ? signalAt(signals, path) : undefined);

  const render = (node: HyperNode): preact.JSX.Element | null => {
    if (!visible(node)) return null;
    const { attrs } = node;
    const disabled = !host || attrs.disabled === true;
    const children = () => node.children.map(render);
    const gap = str(attrs.gap) || "medium";
    switch (node.type) {
      case "column":
        return <div key={node.id} class={`hyper-column gap-${gap} align-${str(attrs.align) || "stretch"}`}>{children()}</div>;
      case "row":
        return <div key={node.id} class={`hyper-row gap-${str(attrs.gap) || "small"} justify-${str(attrs.justify) || "start"}`}>{children()}</div>;
      case "card":
        return (
          <section key={node.id} class={`hyper-card gap-${gap}`}>
            {attrs.title ? <h3>{str(attrs.title)}</h3> : null}
            {children()}
          </section>
        );
      case "list": {
        const items = node.children.filter(visible);
        return (
          <ul key={node.id} class="hyper-list">
            {items.length === 0 && attrs.empty ? <li class="quiet">{str(attrs.empty)}</li> : items.map((item) => <li key={item.id}>{render(item)}</li>)}
          </ul>
        );
      }
      case "tabs": {
        const all = node.children.filter((child) => child.type === "tab" && visible(child));
        const path = str(attrs.bind);
        const bound = path ? value(path) : tabs[node.id];
        const selected = all.find((tab) => tab.id === bound) ?? all[0];
        const select = (id: string) => {
          if (!host) return;
          if (path) host.write(path, id);
          else setTabs((kept) => ({ ...kept, [node.id]: id }));
          if (attrs.onChange) host.trigger(node.id, "onChange");
        };
        return (
          <div key={node.id} class="hyper-tabs">
            <div role="tablist">
              {all.map((tab) => (
                <button key={tab.id} role="tab" type="button" aria-selected={tab === selected} onClick={() => select(tab.id)}>
                  {str(tab.attrs.label) || tab.id}
                </button>
              ))}
            </div>
            {selected ? <div role="tabpanel" class={`hyper-column gap-${str(selected.attrs.gap) || "medium"}`}>{selected.children.map(render)}</div> : null}
          </div>
        );
      }
      case "tab":
        return null;
      // Drawn in place, never over the wallet's own screen.
      case "dialog":
        if (attrs.open === false) return null;
        return (
          <section key={node.id} class={`hyper-card hyper-dialog gap-${gap}`} aria-label={str(attrs.title) || undefined}>
            {attrs.title ? <h3>{str(attrs.title)}</h3> : null}
            {children()}
            {attrs.onDismiss && host ? (
              <button type="button" class="hyper-button plain" onClick={() => host.trigger(node.id, "onDismiss")}>
                Close
              </button>
            ) : null}
          </section>
        );
      case "text": {
        const variant = str(attrs.variant);
        const text = str(attrs.text);
        if (variant === "h1") return <h2 key={node.id} class="hyper-text">{text}</h2>;
        if (variant === "h2") return <h3 key={node.id} class="hyper-text">{text}</h3>;
        if (variant === "h3") return <h4 key={node.id} class="hyper-text">{text}</h4>;
        if (variant === "code") return <code key={node.id} class="hyper-code">{text}</code>;
        return <p key={node.id} class={variant === "caption" ? "hyper-text quiet" : "hyper-text"}>{text}</p>;
      }
      case "notice": {
        const variant = tone(str(attrs.variant));
        return (
          <div key={node.id} class={`hyper-notice ${variant}`} role={variant === "warning" || variant === "failure" ? "alert" : "status"}>
            {attrs.title ? <strong>{str(attrs.title)}</strong> : null}
            <p>{str(attrs.text)}</p>
          </div>
        );
      }
      case "badge":
        return <span key={node.id} class={`hyper-badge ${tone(str(attrs.variant) || "neutral")}`}>{str(attrs.text)}</span>;
      case "image": {
        const src = str(attrs.src);
        const alt = str(attrs.alt);
        if (!shownImage(src)) return alt ? <span key={node.id} class="quiet">[{alt}]</span> : null;
        return <img key={node.id} src={src} alt={alt} class={`hyper-image ${str(attrs.variant) || "inline"}`} />;
      }
      case "divider":
        return <hr key={node.id} class="hyper-divider" />;
      case "progress": {
        const label = str(attrs.label);
        if (str(attrs.variant) === "spinner") {
          return (
            <div key={node.id} role="status" class="hyper-row gap-small">
              <span class="spinner" aria-hidden="true" />
              {label ? <span>{label}</span> : null}
            </div>
          );
        }
        const at = attrs.value;
        return (
          <label key={node.id} class="hyper-field">
            {label ? <span class="hyper-label">{label}</span> : null}
            <progress max={1} value={typeof at === "number" ? Math.min(1, Math.max(0, at)) : undefined} />
          </label>
        );
      }
      case "button": {
        const variant = str(attrs.variant) || "secondary";
        return (
          <button key={node.id} type="button" class={`hyper-button ${variant}`} disabled={disabled} onClick={() => host?.trigger(node.id, "onPress")}>
            {str(attrs.label)}
          </button>
        );
      }
      case "input":
        return <TextInput key={node.id} node={node} shown={value(str(attrs.bind))} host={host} disabled={disabled} />;
      case "checkbox": {
        const path = str(attrs.bind);
        return (
          <label key={node.id} class="hyper-check">
            <input
              type="checkbox"
              role={str(attrs.variant) === "switch" ? "switch" : undefined}
              checked={value(path) === true}
              disabled={disabled}
              onChange={(e) => {
                if (path) host?.write(path, e.currentTarget.checked);
                if (attrs.onChange) host?.trigger(node.id, "onChange");
              }}
            />
            <span>{str(attrs.label)}</span>
          </label>
        );
      }
      case "select": {
        const path = str(attrs.bind);
        const selected = value(path);
        const options = (Array.isArray(attrs.options) ? attrs.options : []).filter(
          (o): o is { value: string; label?: string } => typeof o === "object" && o !== null && typeof (o as { value?: unknown }).value === "string",
        );
        const choose = (chosen: string) => {
          if (path) host?.write(path, chosen);
          if (attrs.onChange) host?.trigger(node.id, "onChange");
        };
        if (str(attrs.variant) === "radio" || str(attrs.variant) === "segmented") {
          return (
            <fieldset key={node.id} class={`hyper-choices ${str(attrs.variant)}`} disabled={disabled}>
              {attrs.label ? <legend>{str(attrs.label)}</legend> : null}
              {options.map((o) => (
                <label key={o.value} class={selected === o.value ? "on" : undefined}>
                  <input type="radio" name={node.id} checked={selected === o.value} onChange={() => choose(o.value)} />
                  {str(o.label) || o.value}
                </label>
              ))}
            </fieldset>
          );
        }
        return (
          <label key={node.id} class="hyper-field">
            {attrs.label ? <span class="hyper-label">{str(attrs.label)}</span> : null}
            <select disabled={disabled} value={typeof selected === "string" ? selected : ""} onChange={(e) => choose(e.currentTarget.value)}>
              {typeof selected === "string" ? null : <option value="" disabled />}
              {options.map((o) => (
                <option key={o.value} value={o.value}>
                  {str(o.label) || o.value}
                </option>
              ))}
            </select>
          </label>
        );
      }
      case "slider": {
        const path = str(attrs.bind);
        const at = value(path);
        const min = num(attrs.min, 0);
        return (
          <label key={node.id} class="hyper-field">
            {attrs.label ? <span class="hyper-label">{`${str(attrs.label)}${typeof at === "number" ? `: ${at}` : ""}`}</span> : null}
            <input
              type="range"
              disabled={disabled}
              min={min}
              max={num(attrs.max, 100)}
              step={num(attrs.step, 1)}
              value={typeof at === "number" ? at : min}
              onInput={(e) => path && host?.write(path, Number(e.currentTarget.value))}
              onChange={() => attrs.onChange && host?.trigger(node.id, "onChange")}
            />
          </label>
        );
      }
      // Files are not sent from the web wallet.
      default:
        return null;
    }
  };

  return <div class="hyper">{props.tree.map(render)}</div>;
}
