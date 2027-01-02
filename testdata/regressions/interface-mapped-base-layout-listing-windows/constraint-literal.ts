// As constraint-declared.ts, with a type literal `M` that reads `Base<M, "a">["foo"]` while its members are resolved:
// `Base<M, "a">` is listed from all of `M`, with `foo`.
export {};
function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
declare const cA: new () => Base<M, "a">;
const a = wrap(cA);
const af: "a" = a.foo;
type M = { [n: boolean]: Base<M, "a">["foo"]; foo: string };
type Base<O, T> = { [K in keyof O]: T };
