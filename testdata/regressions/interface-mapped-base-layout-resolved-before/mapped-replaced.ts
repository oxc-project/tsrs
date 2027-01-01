// `Base<"b">` is resolved while `Keys` is, with no properties, and keeps them; `Base<T>`, listed after, has `foo`.
export {};
declare const first: Keys;
first.foo;
type Keys = { [n: boolean]: Base<"b">["foo"]; foo: string };
type Base<T> = { [K in keyof Keys]: T };
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const k: keyof Box<"b"> = "foo";
