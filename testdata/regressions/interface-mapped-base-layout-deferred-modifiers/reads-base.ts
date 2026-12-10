// The deferred modifiers type reads Base<T>["y"]. Go computes it after marking Base<"b"> reduced, so it sees y as
// number and Mod<"b"> is { b: 2 }, whether or not an exemplar exists.
export {};
declare const w: Wrap<"b">;
w.y;
const check: { b: 2 } = null! as Mod<"b">;

function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
type Wrap<T> = BoxOf<Base<T>>;

interface Empty {}
type Mod<T> = T extends string ? (Base<T>["y"] extends never ? { a: 1 } : { b: 2 }) : never;
type Base<T> = { [K in keyof (Empty | Mod<T>)]: T } & { x: T; y: number } & { x: "a" };
