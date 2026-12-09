// An interface extending an intersection led by a mapped type, two of whose constituents instantiate one type literal.
// Where they agree, the name they share is one plain property and the interface has members; where they disagree on a
// literal type, the intersection reduces to never and the interface has none, whether the intersection is reduced
// before or after the interface's members are resolved.
interface A { foo: string }
type L<T, U> = { x: T; (u: U): void };
type Base<T> = { [K in keyof A]: T } & L<T, 1> & L<"a", 2>;
interface I<T> extends Base<T> {}
declare const a: I<"a">;
declare const b: I<"b">;
declare const c: I<"c">;
const fa: number = a.foo;
const xa: number = a.x;
const fb: number = b.foo;
const kb: keyof I<"b"> = "foo";
const nb: never = null! as Base<"b">;
const nc: never = null! as Base<"c">;
const fc: number = c.foo;
const kc: keyof I<"c"> = "x";
