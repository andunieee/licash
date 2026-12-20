// Cassis, through the node the worker runs on the notes: an invoice paid (from
// Send, or asked by a merchant's order), a merchant's order page followed, a
// link to be paid at while the page is open, and the payments made so.

import { useEffect, useState } from "preact/hooks";
import { useCore, useHostState } from "./app";
import { arrivesIn, closedSaid, hubOf, payeeShort, statusWord, through } from "./cassis-logic";
import { failureOf } from "./core";
import { FeeLine } from "./fee-sheet";
import { ago, compared, msat, parseSats } from "./format";
import { Hyper } from "./hyper";
import { Actions, Button, Copy, Field, Figures, Group, Line, Outcome, Problem, Qr, Sheet, TopBar } from "./parts";
import { useRouter } from "./router";
import type { CassisInvoice, CassisRoute, CassisStatus, Failure } from "./types";

const FINISHES = "It finishes by itself. If it can't, your sats come back.";

type Paid = { payment_hash: string; status: CassisStatus; failure: string | null };

/**
 * An invoice to pay: what it asks (the invoice's own words, never a page's),
 * the route found from a hub holding enough, what it costs and when it
 * arrives; then paid. `done` leaves.
 */
export function CassisPay(props: { invoice: CassisInvoice; header?: preact.JSX.Element; done: () => void; testid?: string }) {
  const core = useCore();
  const { invoice } = props;
  const [route, setRoute] = useState<CassisRoute | null>(null);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [paid, setPaid] = useState<Paid | null>(null);
  const expired = invoice.expires_at <= Date.now() / 1000;
  useEffect(() => {
    if (expired) return;
    let live = true;
    core.call<CassisRoute>("cassis_quote", { invoice: invoice.json }).then(
      (found) => live && setRoute(found),
      (e) => live && setFailure(failureOf(e)),
    );
    return () => {
      live = false;
    };
  }, [invoice.json]);
  const pay = async () => {
    if (!route) return;
    setFailure(null);
    try {
      setPaid(await core.call<Paid>("cassis_pay", { invoice: invoice.json, network: route.network }));
    } catch (e) {
      setFailure(failureOf(e));
    }
  };
  if (paid) {
    const waiting = paid.status.kind === "pending";
    const failed = paid.status.kind === "failed" || paid.status.kind === "refunded";
    return (
      <div class="stack" data-testid={props.testid ?? "cassis-paid"}>
        {props.header}
        <Outcome
          mark={failed ? "failed" : waiting ? "waiting" : "done"}
          title={statusWord(paid.status)}
          line={waiting ? FINISHES : failed ? (paid.failure ?? "Nothing was paid.") : msat(invoice.amount_msat)}
          cheer
        >
          <Button label="Done" onClick={props.done} testid="done" />
        </Outcome>
      </div>
    );
  }
  return (
    <div class="stack" data-testid={props.testid ?? "cassis-pay"}>
      {props.header}
      <Figures msat={invoice.amount_msat} testid="review-amount" compared />
      {invoice.description ? (
        <p class="center wrap" data-testid="for">
          {invoice.description}
        </p>
      ) : null}
      <Group>
        <Line label="To" value={payeeShort(invoice.payee)} testid="to" />
        {route ? (
          <>
            <FeeLine label="Fee" fee={route.fee_msat} amount={invoice.amount_msat} testid="fee" />
            {route.fee_msat > 0 ? <Line label="Total" value={compared(route.cost_msat)} testid="total" /> : null}
            <Line label="Arrives" value={arrivesIn(route.expected_wait_secs)} testid="arrives" />
            <Line label="From" value={hubOf(route.network)} testid="from" />
            <Line label="Through" value={through(route.hops.length)} testid="through" />
          </>
        ) : !failure && !expired ? (
          <Line label="Fee" value="Finding a route…" testid="finding" />
        ) : null}
      </Group>
      {expired ? <Problem title="Can't pay this" failure="This invoice has expired." /> : null}
      {failure ? <Problem title={route ? "Not paid" : "Can't pay this"} failure={failure} /> : null}
      <Actions follow>
        <Button label="Pay" onClick={pay} disabled={!route || expired} testid="pay" />
      </Actions>
    </div>
  );
}

/** A merchant's order at `uri`: its page, and what it asks to pay or offers. */
export function Order(props: { uri: string }) {
  const core = useCore();
  const router = useRouter();
  const state = useHostState();
  const cassis = state?.cassis;
  const order = cassis?.order && cassis.order.uri === props.uri ? cassis.order : null;
  const [failure, setFailure] = useState<Failure | null>(null);
  useEffect(() => {
    if (order && !order.closed) return;
    core.call("cop_open", { uri: props.uri }).catch((e) => setFailure(failureOf(e)));
    // Leaving ends the flow: the merchant keeps its session, which a later scan resumes.
    return () => void core.call("cop_close").catch(() => {});
  }, [props.uri]);
  const leave = () => router.pop();
  const metadata = order?.page?.metadata ?? null;
  const host = order && !order.closed
    ? {
        write: (path: string, value: unknown) => void core.call("cop_signal", { path, value }).catch((e) => setFailure(failureOf(e))),
        trigger: (id: string, event: string) => void core.call("cop_trigger", { id, event }).catch((e) => setFailure(failureOf(e))),
      }
    : undefined;
  const dismiss = () => core.call("cop_dismiss");
  return (
    <main class="page" data-testid="order">
      <TopBar title={metadata?.name ?? "Order"} back={leave} />
      {metadata?.description ? <p class="quiet center wrap">{metadata.description}</p> : null}
      {order?.page?.tree.length ? (
        <div class="hyper-frame" data-testid="order-page">
          <Hyper tree={order.page.tree} signals={order.page.signals} host={host} />
        </div>
      ) : !failure ? (
        <p class="quiet center" data-testid="order-opening">
          Opening the order…
        </p>
      ) : null}
      {order?.closed ? (
        <Outcome mark="ask" title="Order ended" line={closedSaid(order.reason)}>
          <Button label="Done" onClick={leave} testid="done" />
        </Outcome>
      ) : null}
      {failure ? <Problem title="Can't open this order" failure={failure} /> : null}
      {order?.request ? (
        <Sheet title="Pay" close={() => void dismiss()}>
          <CassisPay invoice={order.request} done={() => void dismiss()} testid="order-pay" />
        </Sheet>
      ) : null}
      {order?.offer && !order.request ? <Offer offer={order.offer} dismiss={dismiss} /> : null}
    </main>
  );
}

/** The merchant offers money (a refund): an invoice for it is made on acceptance. */
function Offer(props: { offer: { amount_sat: number; description: string | null }; dismiss: () => Promise<unknown> }) {
  const core = useCore();
  const [failure, setFailure] = useState<Failure | null>(null);
  const [accepted, setAccepted] = useState(false);
  const accept = async () => {
    setFailure(null);
    try {
      await core.call("cop_accept_offer");
      setAccepted(true);
    } catch (e) {
      setFailure(failureOf(e));
    }
  };
  return (
    <Sheet title="Receive" close={() => void props.dismiss()}>
      <Figures msat={props.offer.amount_sat * 1000} testid="offer-amount" />
      {props.offer.description ? <p class="center wrap">{props.offer.description}</p> : null}
      {accepted ? <p class="quiet center" data-testid="offer-accepted">Accepted: it arrives once the merchant pays.</p> : null}
      {failure ? <Problem title="Couldn't accept it" failure={failure} /> : null}
      <Actions>
        {accepted ? null : <Button label="Accept" onClick={accept} testid="accept-offer" />}
        <Button label={accepted ? "Done" : "Decline"} kind="quiet" onClick={() => props.dismiss().then(() => {})} testid="decline-offer" />
      </Actions>
    </Sheet>
  );
}

/** A link to be paid at, served while this page is open: an amount or the payer's, and what it is for. */
export function CassisLink() {
  const core = useCore();
  const router = useRouter();
  const [amount, setAmount] = useState("");
  const [description, setDescription] = useState("");
  const [uri, setUri] = useState<string | null>(null);
  const [failure, setFailure] = useState<Failure | null>(null);
  const make = async () => {
    setFailure(null);
    const sats = parseSats(amount);
    try {
      const made = await core.call<{ uri: string }>("cassis_link", { amount_sat: sats && sats > 0 ? sats : null, description: description.trim() || null });
      setUri(made.uri);
    } catch (e) {
      setFailure(failureOf(e));
    }
  };
  return (
    <main class="page" data-testid="cassis-link">
      <TopBar title="Cassis link" back={() => router.pop()} />
      {uri ? (
        <>
          <Qr text={uri} />
          <Copy text={uri} testid="link" />
          <p class="quiet center wrap">Paid while this wallet is open, from any Cassis wallet.</p>
          <Actions>
            <Button label="New link" kind="quiet" onClick={() => setUri(null)} testid="new-link" />
          </Actions>
        </>
      ) : (
        <>
          <Field label="Amount (sat)" hint="Leave it empty to let the payer choose">
            <input inputMode="numeric" value={amount} onInput={(e) => setAmount(e.currentTarget.value)} data-testid="link-amount" />
          </Field>
          <Field label="For (optional)">
            <input value={description} onInput={(e) => setDescription(e.currentTarget.value)} maxLength={120} data-testid="link-for" />
          </Field>
          {failure ? <Problem title="Couldn't make the link" failure={failure} /> : null}
          <Actions follow>
            <Button label="Make link" onClick={make} testid="make-link" />
          </Actions>
        </>
      )}
    </main>
  );
}

/** The Cassis payments made and received, newest first. */
export function CassisPayments() {
  const router = useRouter();
  const cassis = useHostState()?.cassis;
  const payments = cassis?.payments ?? [];
  return (
    <main class="page" data-testid="cassis-payments">
      <TopBar title="Cassis" back={() => router.pop()} />
      {cassis?.problem ? <Problem title="Cassis isn't running" failure={cassis.problem} /> : null}
      {payments.length ? (
        <Group>
          {payments.map((p) => (
            <Line
              key={p.payment_hash}
              label={`${p.incoming ? "Received" : "Paid"} · ${ago(p.at)}`}
              value={`${p.incoming ? "+" : "−"}${msat(p.amount_msat)}`}
              quiet={statusWord(p.status) === "Paid" ? hubOf(p.network) : statusWord(p.status)}
              testid="cassis-payment"
            />
          ))}
        </Group>
      ) : (
        <p class="quiet center">No Cassis payments yet.</p>
      )}
      <Actions>
        <Button label="Cassis link" kind="quiet" onClick={() => router.push({ page: "cassis", sub: "link" })} testid="open-link" />
      </Actions>
    </main>
  );
}
