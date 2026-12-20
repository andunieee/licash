// What the Cassis screens say, apart from them: the hub a network is, when
// a payment arrives, what became of one, and the values an order page binds.

import { middle, span } from "./format";
import type { CassisStatus } from "./types";

/** The hub a `licash::<host>` network is at: its host. */
export function hubOf(network: string): string {
  return network.startsWith("licash::") ? network.slice("licash::".length) : network;
}

/** When a payment of `secs` expected seconds arrives: `In seconds`, else about how long. */
export function arrivesIn(secs: number): string {
  return secs < 60 ? "In seconds" : `In about ${span(secs * 1000)}`;
}

/** Whom an invoice pays, when it names nothing else: its payee's key, shortened. */
export function payeeShort(payee: string): string {
  return middle(payee, 8, 6);
}

/** Through whom a route goes: `Direct`, or how many routers. */
export function through(hops: number): string {
  return hops === 0 ? "Direct" : `${hops} router${hops === 1 ? "" : "s"}`;
}

/** What became of a payment, in a word. */
export function statusWord(status: CassisStatus): string {
  switch (status.kind) {
    case "pending":
      return "Under way";
    case "succeeded":
      return "Paid";
    case "failed":
      return "Failed";
    case "refunded":
      return "Refunded";
  }
}

/** The value at the dotted `path` of an order page's signals (`order.note`), if any. */
export function signalAt(signals: Record<string, unknown> | null | undefined, path: string): unknown {
  let at: unknown = signals ?? undefined;
  for (const key of path.split(".")) {
    if (at === null || typeof at !== "object" || Array.isArray(at)) return undefined;
    at = (at as Record<string, unknown>)[key];
  }
  return at;
}

/** Why an order ended, said plainly: the merchant's reason, or that it is over. */
export function closedSaid(reason: string | null): string {
  if (!reason) return "The merchant ended this order.";
  if (reason === "session_not_found") return "The merchant no longer has this order.";
  return reason;
}

/** Whether an image of an order page may be shown: inline data only, as loading one from elsewhere tells that server who looks. */
export function shownImage(src: string): boolean {
  return src.startsWith("data:image/");
}
