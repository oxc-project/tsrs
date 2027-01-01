// `Lit<"a">` is resolved while `Lit<T>` is, with no properties, and keeps them in `Base<"a">`, created before it.
// `Other<U>` lists that base; `Box<"b">` lists its own, which has `x`.
export {};
declare const early: Base<"a">;
declare const first: Lit<number>;
first.x;
interface Keys { foo: string }
type Lit<T> = { [n: boolean]: Base<"a">["x"]; x: T };
type Base<T> = { [K in keyof Keys]: T } & Lit<T>;
interface Other<U> extends Base<"a"> {}
declare const o: Other<1>;
o.foo;
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const bx: "b" = b.x;
