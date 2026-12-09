// A mapped type over a type literal that is being resolved: its index signature reads `Box<"a">`, whose base is listed
// with no properties. `Box<"b">`, resolved after, has `foo`.
export {};
declare const first: Keys;
first.foo;
type Keys = { [n: number]: Box<"a">["foo"]; foo: string };
type Base<T> = { [K in keyof Keys]: T };
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const bf: "b" = b.foo;
