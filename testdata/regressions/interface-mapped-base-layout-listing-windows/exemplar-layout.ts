// Listing `Base<K, "b">` for `wrap`'s class computes its template, which reads `Box<"b">`: that layout is created from
// `Base<K, "b">` before it has members. `Box<"c">`, whose base has the same keys, has `x`.
export {};
declare const Ctor: new <T>() => Base<K, T>;
const w = wrap(null! as new () => Base<K, "b">);
w.not;
const c: C<string> = null! as Box<"c">;
type Base<O, T> = { [P in keyof O]: keyof Box<"b"> };
declare class K { x: "x" }
class C<T> extends Ctor<T> {}
function wrap<B extends object>(BaseCtor: new () => B) {
    class Inner extends BaseCtor {}
    return new Inner();
}
interface Box<T> extends Base<K, T> {}
