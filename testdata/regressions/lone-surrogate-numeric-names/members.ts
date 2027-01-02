// Enum members, interfaces with a number index signature and array element access check member names too.
enum E { "\uD800" = 1, "a\uDC00" = 2 }
const e: "z" = E["\uD800"];
interface I { [n: number]: string; "\uD800": string }
interface J extends I { "5\uDBFF": string }
const j: "z" = null! as J;
declare const arr: number[];
const x: "z" = arr["\uD800"];
export {};
