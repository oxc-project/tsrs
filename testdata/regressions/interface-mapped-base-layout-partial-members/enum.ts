// An enum object's members are set before its number index info: an initializer that reads `Box<"z">` lists a base
// with no index info. `Box<"b">`, resolved after, has a number index signature.
export {};
declare const first: typeof E;
first.A;
declare const z: Box<"z">;
enum E { A = z.A.length, B = 2 }
type Base<T> = { [K in keyof typeof E]: T };
interface Box<T> extends Base<T> {}
declare const b: Box<"b">;
const b0: "b" = b[0];
