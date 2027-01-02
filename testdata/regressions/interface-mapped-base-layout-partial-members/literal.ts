// Resolving `Lit<number>` resolves the type literal `Lit<T>`, whose members read as empty until it is done. Its
// invalid index signature (no index info, so its instantiations may be repeated) reads `Box<"a">`, whose base lists
// `Lit<"a">` with no properties then. `Box<"b">`, resolved after, has `x`.
export {};
declare const first: Lit<number>;
first.x;
interface Keys { foo: string }
type Lit<T> = { [n: boolean]: Box<"a">["foo"]; x: T };
type Base<T> = { [K in keyof Keys]: T } & Lit<T>;
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const bx: "b" = b.x;
