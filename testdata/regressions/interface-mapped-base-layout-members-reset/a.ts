// B's base types read C<number> and D<string>, whose mapped bases are listed from B's members without B's bases while
// those are being resolved. B's members are reset once its base types are known: bases listed after that see all of B
// (C<boolean>), those listed before keep what they listed (D<string>, M<B, string>).
interface A { a: number; [k: string]: any; }
interface Box<X> { x: X; }
interface Box2<Y> { y: Y; }
interface B extends Box<C<number>["b"]>, Box2<D<string>["b"]>, A { b: string; }
type M<O, T> = { [K in keyof O]: T };
interface C<T> extends M<B, T> {}
interface D<T> extends M<B, T> {}
declare const d: D<string>;
const d1: number = d.a;
const d2: number = d["anything"];
declare const m: M<B, string>;
const m1: number = m.a;
const m2: number = m["anything"];
declare const c: C<boolean>;
const c1: number = c.a;
const c2: number = c["anything"];
const c3: number = c.x;
