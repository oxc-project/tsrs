// As exemplar-layout.ts, through an index signature of the keys: listing `Base<Keys, "b">` reads `Box<"b">` before
// that base has members. `Box<T>` lists `0` from a base with the same keys.
export {};
type Base<O, T> = { [K in keyof O]: T } & ((type: string) => Box<T>);
type Tuple = [Wrap<"b">["foo"]];
type Wrap<T> = BoxOf<Base<Keys, T>>;
function f<T>(p: Box<T>) {
    const s: string = p[0];
}
interface Box<T> extends Base<Keys, T> {}
interface Keys {
    0: "zero";
    [n: boolean]: keyof Box<"b">;
}
type Ret<F> = F extends (...a: any[]) => infer R ? R : never;
function wrap<B extends object>(BaseCtor: new () => B) {
    class Inner extends BaseCtor {}
    return new Inner();
}
type BoxOf<B extends object> = Ret<typeof wrap<B>>;
