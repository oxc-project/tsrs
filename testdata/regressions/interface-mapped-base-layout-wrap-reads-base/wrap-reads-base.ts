// Found by tools/fuzz/member-layout.mjs: B0<1>'s modifiers type C0<1> reads W0<1>["foo"], the class that extends B0<1>,
// so it must be computed when Go's listing of B0<1> computes it. --fast reports the circular instantiation from
// another place (expected.fast.txt).
export {};
const v1: { b: 2 } = null! as C0<1>;
type L0<T, U> = {};
type B0<T> = { +readonly [K in keyof C0<T>]?: L0<"b", "c">["x"] } & { toBe(e: T): void };
type W0<T> = BoxOf<B0<T>>;
function wrap<B extends object>(C: new () => B) {
    class Box extends C {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
declare class K1 {}
type C0<T> = T extends 1 ? (W0<1>["foo"] extends never ? K1 : K1) : K1;
