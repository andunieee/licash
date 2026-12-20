import { describe, expect, test } from "bun:test";
import { arrivesIn, closedSaid, hubOf, payeeShort, shownImage, signalAt, statusWord, through } from "../src/cassis-logic";

describe("cassis", () => {
  test("a licash network is its hub's host", () => {
    expect(hubOf("licash::hub.example.org")).toBe("hub.example.org");
    expect(hubOf("licash::localhost:8080")).toBe("localhost:8080");
    expect(hubOf("lightning")).toBe("lightning");
  });

  test("when a payment arrives and through whom", () => {
    expect(arrivesIn(3)).toBe("In seconds");
    expect(arrivesIn(600)).toBe("In about 10 min");
    expect(through(0)).toBe("Direct");
    expect(through(1)).toBe("1 router");
    expect(through(2)).toBe("2 routers");
    expect(payeeShort("a".repeat(64))).toBe(`${"a".repeat(8)}…${"a".repeat(6)}`);
  });

  test("what became of a payment, in a word", () => {
    expect(statusWord({ kind: "pending" })).toBe("Under way");
    expect(statusWord({ kind: "succeeded", preimage: "00" })).toBe("Paid");
    expect(statusWord({ kind: "failed", reason: "no route" })).toBe("Failed");
    expect(statusWord({ kind: "refunded" })).toBe("Refunded");
  });

  test("an order page's bound values are read by their dotted path", () => {
    const signals = { order: { note: "no onions", count: 2 }, list: [1] };
    expect(signalAt(signals, "order.note")).toBe("no onions");
    expect(signalAt(signals, "order.count")).toBe(2);
    expect(signalAt(signals, "order.missing")).toBeUndefined();
    expect(signalAt(signals, "list.0")).toBeUndefined();
    expect(signalAt(null, "order.note")).toBeUndefined();
  });

  test("why an order ended, and which images it shows", () => {
    expect(closedSaid(null)).toBe("The merchant ended this order.");
    expect(closedSaid("session_not_found")).toBe("The merchant no longer has this order.");
    expect(closedSaid("Sold out")).toBe("Sold out");
    expect(shownImage("data:image/png;base64,AAAA")).toBe(true);
    expect(shownImage("https://shop.example/pizza.png")).toBe(false);
  });
});
