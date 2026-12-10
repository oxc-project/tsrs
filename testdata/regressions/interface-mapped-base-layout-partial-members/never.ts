// As in literal.ts, but `Base<"b">` repeats `x` with two literal types and reduces to never, while `Box<"a">`'s base,
// listed while `Lit<T>` is resolved, has no `x` to repeat.
export {};
declare const first: Lit<number, number>;
first.x;
interface Keys { foo: string }
type Lit<T, U> = { [n: boolean]: Box<"a">["foo"]; x: T; y: U };
type Base<T> = { [K in keyof Keys]: T } & Lit<T, 1> & Lit<"a", T>;
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
b.foo;
const n: never = null! as Base<"b">;
