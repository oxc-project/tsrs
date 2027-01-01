// Listing `Box`'s base `Base<"a">` resolves `Lit<T, U>`, whose index signature resolves `Lit<"a", "a">` while
// `Lit<T, U>` has no members yet, so that constituent of `Base<"a">` keeps none. `Base<"b">`, listed after, has `x` in
// two constituents with types "b" and "a" and reduces to never.
export {};
declare const a: Wrap<"a">;
a.foo;
declare const b: Wrap<"b">;
b.foo;
const nb: never = null! as Base<"b">;
function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
type Wrap<T> = BoxOf<Base<T>>;
interface Keys { foo: string }
type Lit<T, U> = { [n: boolean]: Lit<"a", "a">["x"]; x: T; (u: U): void };
type Base<T> = { [K in keyof Keys]: T } & Lit<T, 1> & Lit<"a", T>;
