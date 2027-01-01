// `Lit<"b">` is resolved while `Lit<T>` is, with no properties, and keeps them in `Base<"b">`, created before it.
// `Box<T>`'s base, listed after, has `x`; `Other<U>`'s does not.
export {};
declare const early: Base<"b">;
declare const first: Lit<number>;
first.x;
interface Keys { foo: string }
type Lit<T> = { [n: boolean]: Lit<"b">["x"]; x: T };
type Base<T> = { [K in keyof Keys]: T } & Lit<T>;
interface Box<T> extends Base<T> {}
declare const a: Box<"a">;
a.x;
interface Other<U> extends Base<"b"> { k: this["x"]; u: U }
