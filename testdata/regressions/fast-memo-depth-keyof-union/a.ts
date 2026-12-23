// As fast-memo-depth-keyof, for the answer --fast remembers for `keyof` of a union of 16 or more types.
type M<N extends string> = { [K in "same" | N as Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<K>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>]: number };
type U = M<"a"> | M<"b"> | M<"c"> | M<"d"> | M<"e"> | M<"f"> | M<"g"> | M<"h"> | M<"i"> | M<"j"> | M<"k"> | M<"l"> | M<"m"> | M<"n"> | M<"o"> | M<"p">;
type W1 = keyof U;
type W2 = keyof U;
type W3 = keyof U;
type W4 = keyof U;
const w1: W1 = "same";
const w2: W2 = "same";
const w3: W3 = "same";
const w4: W4 = "same";
type Deep<T> = Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<keyof (T extends any ? U : never) & string>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>;
type R = Deep<string>;
export const r: R = "same";
