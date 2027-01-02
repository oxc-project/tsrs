export {};
declare const early: Base<"b">;
declare const first: Lit<number>;
first.x;
declare const a: Box<"a">;
a.x;
declare const k: keyof Other<1>;
const bad: "foo" | "u" = k;
interface Keys { foo: string }
type Lit<T> = { [n: boolean]: Lit<"b">["x"]; x: T };
type Base<T> = { [K in keyof Keys]: T } & Lit<T>;
interface Box<T> extends Base<T> {}
interface Other<U> extends Base<"b"> { u: U }
