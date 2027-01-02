// Resolving the members of `Base<Keys, "a">` computes its constraint `keyof Keys` once they read as empty. That
// resolves the declared members of `Keys`, whose index signature reads `Base<Keys, "a">["foo"]` and finds none. The
// members are then listed from all of `Keys`, with its index signature.
export {};
function wrap<B extends object>(BaseCtor: new () => B) {
    class Box extends BaseCtor {}
    return new Box();
}
declare const cA: new () => Base<Keys, "a">;
const a = wrap(cA);
const a0: "a" = a[0];
interface Keys {
    [n: number]: Base<Keys, "a">["foo"];
    foo: string;
}
type Base<O, T> = { [K in keyof O]: T };
