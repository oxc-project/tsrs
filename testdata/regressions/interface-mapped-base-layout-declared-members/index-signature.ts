export {};
declare const first: Keys;
first.foo;
interface Keys {
    [n: number]: Box<"a">["foo"];
    foo: string;
}
type Base<T> = { [K in keyof Keys]: T };
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const b0: "b" = b[0];
