// As literal-never.ts with one type literal: Wrap<"b"> keeps its property x.
export {};
declare const a: Wrap<"a">;
a.extra;
declare const b: Wrap<"b">;
const bx: "b" = b.x;

function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
type Wrap<T> = BoxOf<Base<T>>;

interface Empty {}
type Lit<T> = { [n: boolean]: Lit<"a">["x"]; x: T };
type PickEmpty<T> = T extends "a" ? (Lit<number>["x"] extends never ? Empty : Empty) : Empty;
type Base<T> = { [K in keyof (Empty | PickEmpty<T>)]: T } & Lit<T> & { extra: number };
