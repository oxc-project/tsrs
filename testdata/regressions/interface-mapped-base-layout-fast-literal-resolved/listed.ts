export {};
declare const early: Base<"a">;
declare const first: Lit<number>;
first.x;
declare const o: Other<1>;
o.foo;
declare const b: Box<"b">;
const bx: "b" = b.x;
interface Keys { foo: string }
type Lit<T> = { [n: boolean]: Lit<"a">["x"]; x: T };
type Base<T> = { [K in keyof Keys]: T } & Lit<T>;
interface Other<U> extends Base<"a"> {}
interface Box<T> extends Base<T> {}
