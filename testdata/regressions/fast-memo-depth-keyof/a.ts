// --fast remembers `keyof M` and whether `M` is generic. Both need 60 nested instantiations for the name type, which
// fits under the limit of 100 where W1 to W4 ask for them, but not inside the 46 levels of `Deep`, where TypeScript
// reports TS2589. The remembered answers must not be used there.
type M = { [K in "k0" | "k1" | "k2" as Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<K>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>]: number };
type W1 = keyof M;
type W2 = keyof M;
type W3 = keyof M;
type W4 = keyof M;
const w1: W1 = "k0";
const w2: W2 = "k1";
const w3: W3 = "k2";
const w4: W4 = "k0";
type Deep<T> = Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<keyof (T extends any ? M : never) & string>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>;
type R = Deep<string>;
export const r: R = "k0";
