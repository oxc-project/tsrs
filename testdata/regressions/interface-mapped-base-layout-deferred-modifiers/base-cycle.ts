// Found by tools/fuzz/member-layout.mjs: listing B0<"b"> for W0<"b"> marks it reduced, then computes its modifiers
// type, which reads X0<"c">["foo"] and so resolves X0's base types: they see B0<"b"> reduced, not a cycle.
export {};
declare const v4: W0<"b">;
v4.u;
type B0<T> = { -readonly [K in keyof (Empty | C0<T>)]: T } & { extra: T };
interface Empty {}
function v6<T>(p: X0<T>) {}
type W0<T> = BoxOf<B0<T>>;
function wrap<B extends object>(C: new () => B) {
    class Box extends C {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
type C0<T> = T extends "b" ? (X0<"c">["foo"] extends never ? K1 : K1) : K1;
interface K1 {}
interface X0<U> extends B0<"b"> { u: U }
