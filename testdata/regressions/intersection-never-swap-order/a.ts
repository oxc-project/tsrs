// Regression for 2-constituent intersection never-reduction property order: properties must be visited in the
// first constituent's order even when the second constituent has fewer properties, so an earlier deciding
// property reduces the intersection to never before reading a later inferred property that depends on it.

declare function isNever(x: never): number;
declare function take(x: string): number;

// Class + interface where the interface has fewer properties and lists the inferred property first.
class Shape { readonly tag = "shape"; area = measure(); w = 1; h = 2; }
interface Circle { area: number; tag: "circle"; }
declare const both: Shape & Circle;
function measure() { return isNever(both); }
export const nIface: number = new Shape().area;

// Conflicting private property listed first on the larger constituent, second on the smaller constituent.
class PrivA { private p = 1; x = gPriv(); e1 = 1; e2 = 2; e3 = 3; }
class PrivB { x = 5; private p = 1; }
declare const vPriv: PrivA & PrivB;
function gPriv() { return take(vPriv); }
export const nPriv: number = new PrivA().x;

// Conflicting literal discriminant listed first on the larger constituent.
class LitA { kind = "a" as const; x = gLit(); e1 = 1; e2 = 2; }
class LitB { x = 5; kind = "b" as const; }
declare const vLit: LitA & LitB;
function gLit() { return take(vLit); }
export const nLit: number = new LitA().x;

// Generic class instantiations with conflicting readonly literals listed first on the larger constituent.
class GenA<T> { readonly kind = "a"; x = gGen(); e1!: T; e2!: T; }
class GenB<T> { x = 5; readonly kind = "b"; b?: T; }
declare const vGen: GenA<number> & GenB<string>;
function gGen() { return take(vGen); }
export const nGen: number = new GenA<1>().x;
