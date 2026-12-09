export {};
declare const first: Keys;
first.foo;
declare const k: Box<"a">["foo"] extends never ? "y" : "y";
interface Parent { [k]: number }
interface Keys extends Parent { foo: string }
type Base<T> = { [K in keyof Keys]: T };
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const by: "b" = b.y;
