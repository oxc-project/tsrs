// The modifiers type is deferred: computing it for Base<"a"> resolves Lit<"a", "a"> while Lit's declared type is
// being resolved, so it keeps no members. Base<"a"> must not stand for Base<"b">, which reduces to never.
export {};
declare const a: Wrap<"a">;
a.x;
declare const b: Wrap<"b">;
b.x;
const nb: never = null! as Base<"b">;

function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
type Wrap<T> = BoxOf<Base<T>>;

interface Empty {}
type Lit<T, U> = { [n: boolean]: Lit<"a", "a">["x"]; x: T; (u: U): void };
type PickEmpty<T> = T extends "a" ? (Lit<"a", 1>["x"] extends never ? Empty : Empty) : Empty;
type Base<T> = { [K in keyof (Empty | PickEmpty<T>)]: T } & Lit<T, 1> & Lit<"a", T>;
