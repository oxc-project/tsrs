// `Base<"a">` is resolved while `Keys` is (its index signature reads it), with no properties, and keeps them. `Box<"a">`
// lists it later; `Box<"b">` lists its own base, which has `foo`.
export {};
declare const first: Keys;
first.foo;
type Keys = { [n: number]: Base<"a">["foo"]; foo: string };
type Base<T> = { [K in keyof Keys]: T };
interface Box<T> extends Base<T> {}
declare const a: Box<"a">;
a.foo;
declare const b: Box<"b">;
const bf: "b" = b.foo;
