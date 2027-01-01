export {};
declare const early: Base<"a">;
declare const first: Lit<number, number>;
first.x;
declare const o: Other<1>;
o.foo;
declare const b: Box<"b">;
b.foo;
const nb: never = null! as Base<"b">;
interface Keys { foo: string }
type Lit<T, U> = { [n: boolean]: Lit<"a", 1>["x"] | Lit<"a", "a">["x"]; x: T; y: U };
type Base<T> = { [K in keyof Keys]: T } & Lit<T, 1> & Lit<"a", T>;
interface Other<U> extends Base<"a"> {}
interface Box<T> extends Base<T> {}
