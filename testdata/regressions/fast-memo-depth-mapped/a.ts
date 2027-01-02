// As fast-memo-depth-keyof, for the answer --fast remembers for whether `M` is generic, asked by a property lookup.
type M = { [K in "k0" | "k1" | "k2" as Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<K>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>]: "v" };
type V1 = M["k0"];
type V2 = M["k1"];
type V3 = M["k2"];
type V4 = M["k0" | "k1"];
const v: [V1, V2, V3, V4] = ["v", "v", "v", "v"];
type Deep<T> = Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<(T extends any ? M : never)["k0"]>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>;
type R = Deep<string>;
export const r: R = "v";
