// Found by tools/fuzz/member-layout.mjs: listing X0<"a">'s base B0<"a"> reads C0<"a">, which reads B0<"a">["foo"]
// once B0<"a"> is marked reduced. C0<"a"> is { b: 2 }.
export {};
const v8: never = null! as X0<"a">;
interface X0<T> extends B0<T> {}
type L0<T, U> = { y: U };
interface Empty {}
type B0<T> = { readonly [K in keyof (Empty | C0<T>)]: T } & ((type: string) => void) & L0<T, 1> & L0<"b", T>;
type C0<T> = T extends string ? (B0<T>["foo"] extends never ? { a: 1 } : { b: 2 }) : never;
const check: { b: 2 } = null! as C0<"a">;
