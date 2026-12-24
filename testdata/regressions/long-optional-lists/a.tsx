// A source with few properties and a target with many optional ones: the first wrong property is still the first in the
// target's order, and properties that the source has from Object or Function count.
// The members of Object, CallableFunction and NewableFunction are known from here on.
export const names = [parseInt.name, Map.name, {}.toString];

interface Props {
  a1?: string; a2?: string; a3?: string; a4?: string; a5?: string; a6?: string; a7?: string; a8?: string;
  b1?: number; b2?: number; b3?: number; b4?: number; b5?: number; b6?: number; b7?: number; b8?: number;
}
interface Named extends Props { name: string; id: number }
interface Printed extends Props { toString?: () => number }
interface Called extends Props { length?: string; bind?: number }
type Either = { [K in keyof (Props & { z: string; y: string })]?: (Props & { z: string; y: string })[K] };

// From its second comparison on, the names of a type are looked up in a table.
declare const once: { a1: string };
declare const kind: { kind: "a" | "b"; c: string };
export const before: [Props, Either, Props & { c?: string }, Named, KindA | KindB] = [
  once, once, once, { name: "", id: 1 }, kind,
];
export const printedBefore: Printed = { toString: () => 1 };
export const calledBefore: Called = { length: "", bind: 1 };

declare const late: { b7: string; b2: string; a4: number };
export const plain: Props = late;
export const mapped: Either = late;
export const both: Props & { c?: string } = late;
export const union: Props | Named = late;

declare const few: { a1: string };
export const missing: Named = few;
export const partly: Named = { id: 1, a2: "" };
export const printed: Printed = few;
declare const call: { (): void; a1: string };
export const called: Called = call;
declare const last: { b8: string };
export const atTheEnd: Called = last;

// A required property after the 16th place.
interface Ended {
  a1?: string; a2?: string; a3?: string; a4?: string; a5?: string; a6?: string; a7?: string; a8?: string;
  b1?: number; b2?: number; b3?: number; b4?: number; b5?: number; b6?: number; b7?: number; b8?: number;
  end: number;
}
declare const ended: { end: number };
declare const wrongEnd: { end: string };
export const endedBefore: Ended = ended;
export const endedWrong: Ended = wrongEnd;

// Compared with each kind on its own, without the property that tells them apart.
interface KindA extends Props { kind: "a"; c: string }
interface KindB extends Props { kind: "b"; c: string }
declare const kinds: { kind: "a" | "b"; c: string; b8: string };
export const byKind: KindA | KindB = kinds;

// Both callbacks are candidates for T, the first in the target's order is the first in the union.
declare function use<T>(options: Props & { m?: () => T; k?: () => T } & {}): T;
declare function pick<T>(options: { [K in keyof Props]?: Props[K] } | { m?: T }): T;
interface Generic<T> extends Props { m?: () => T; k?: () => T }
declare function make<T>(options: Generic<T>): T;
export const madeBefore: [string, string] = [make({ k: () => "" }), use({ k: () => "" })];
export const made: null = make({ k: () => 1 as const, m: () => "s" as const, a1: "" });
export const used: null = use({ k: () => 1, m: () => "s" });
export const picked: null = pick({ m: "s", b1: 1 });

// The second property is the only one that says what U is.
interface Two<T, U> extends Props { m?: () => T; k?: () => U }
declare function two<T, U>(options: Two<T, U>): [T, U];
export const twoBefore = two({ m: () => 1 });
export const twoFirst: null = two({ k: () => "", m: () => 1 });
export const twoAgain: null = two({ k: () => "", m: () => 1 });

declare global {
  namespace JSX {
    interface Element { e: 1 }
    interface IntrinsicElements { box: Props; named: Named; printed: Printed }
  }
}
export const elements = [
  <box b7="" a4={1} />,
  <box a1="" {...late} />,
  <named a1="" />,
  <named id={1} name={2} b1="" />,
  <printed a1="" />,
  <box zz={1} />,
];
